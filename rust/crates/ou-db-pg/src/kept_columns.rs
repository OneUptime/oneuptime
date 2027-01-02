//! A column the caller reads on fewer of a table's records than their read of the table reaches -
//! the address a monitor takes email at, for a Viewer of the whole project who may edit only the
//! monitors carrying one label, or only the ones their team owns - is left out of the other records
//! a read hands back ([`crate::rbac::ColumnWithholdingPlan`]). What it holds there is not read
//! another way either, since a match or an order says it one guess at a time (Node's
//! `OwnedScopePermission.getColumnsKeptToOwners` and `AccessControlPermission
//! .getColumnsKeptToLabels`):
//!
//! - **a filter on it reaches only the records it is read on** ([`query_narrowing`], Node's
//!   `BasePermission.addRecordScopeToQuery` and `AccessControlPermission.getLabelGrantsForQuery`,
//!   of the columns a query compares), and so does a count grouped by a column read on the records
//!   of some labels (Node's `aggregateBy`, of the columns it reads);
//! - **a list is not put in its order** ([`sort_refusal`], Node's `OwnedScopePermission
//!   .checkSortOnColumnsKeptToOwners` and `AccessControlPermission.checkSortOnColumnsKeptToLabels`),
//!   and **a count is not grouped by a column read only on the records the caller or their teams
//!   own** ([`group_refusal`], Node's `DatabaseService.countByGroup`).
//!
//! A record of a table without labels of its own goes by those of the records it names, as the
//! table's own grants do ([`granted_labels_condition_for_unlabelled`]): a Runner's job by its
//! Runner's.
//!
//! A column is kept so only where the read reaches further than the column: none of a table that has
//! nothing to do with labels (for labels) or without owners (for owners), none where every record
//! the read reaches is one the column is read on, and none for a caller with a grant over the whole
//! project that reads it. OneUptime itself and a server admin read everything.

use crate::metadata::{find_column, find_relation, operational_wildcard_for};
use crate::owned_scope::{
    has_owners, narrows_records, owned_only_team_ids_held, owned_records_condition,
};
use crate::props::{DatabaseRequestType, InteractionProps, UserPermission};
use crate::query::ScopePredicate;
use crate::rbac::{
    column_wildcard_for, effective_column_permissions, effective_relation_permissions,
    granted_labels_condition_for_unlabelled, label_join_of, HeldPermissions, RbacEngine,
};
use ou_schema_ir::{PgColumnDescriptor, PgRelationDescriptor, PgTableDescriptor};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

/// What the allow rows of some permissions reach of a labelled table's records (Node's
/// `LabelGrant`): no labels when they reach every record - one of them reaches the whole project,
/// or none is limited to labels - and otherwise the labels they are limited to, with the teams of
/// the grants scoped to Owned beside them, whose records they reach as well.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LabelGrant {
    pub(crate) label_ids: BTreeSet<Uuid>,
    pub(crate) owned_team_ids: Option<BTreeSet<Uuid>>,
}

impl LabelGrant {
    /// Node's `LabelAccess.getGrant`: what the caller's rows granting one of `permissions` reach of
    /// a table's records. `owned_narrows`, asked only where it matters, is whether a grant scoped
    /// to Owned reaches what its holders own alone; it reaches every record otherwise.
    fn of(
        permissions: &[&str],
        held: &HeldPermissions,
        owned_narrows: impl FnOnce() -> bool,
    ) -> Self {
        if permissions
            .iter()
            .any(|permission| held.allowed_project_wide.contains(*permission))
        {
            return Self::default();
        }
        let granting = |row: &&UserPermission| {
            row.is_allow_row() && permissions.contains(&row.permission.as_str())
        };
        let label_ids: BTreeSet<Uuid> = held
            .rows
            .iter()
            .filter(granting)
            .filter(|row| row.is_limited_to_labels())
            .flat_map(|row| &row.label_ids)
            .filter_map(|id| Uuid::parse_str(id.trim()).ok())
            .collect();
        if label_ids.is_empty() {
            return Self::default();
        }
        let owned: Vec<&UserPermission> = held
            .rows
            .iter()
            .filter(granting)
            .filter(|row| row.is_owned_scoped())
            .collect();
        if owned.is_empty() {
            return Self {
                label_ids,
                owned_team_ids: None,
            };
        }
        if !owned_narrows() {
            return Self::default();
        }
        Self {
            label_ids,
            owned_team_ids: Some(team_ids_of(&owned)),
        }
    }

    /// Node's `LabelAccess.isGrantWithin`: whether every record this grant reaches is one `within`
    /// reaches - its labels are all `within`'s, and the teams of its grants scoped to Owned, if it
    /// has any, are all `within`'s too.
    fn is_within(&self, within: &Self) -> bool {
        if !self.label_ids.is_subset(&within.label_ids) {
            return false;
        }
        match (&self.owned_team_ids, &within.owned_team_ids) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(teams), Some(within_teams)) => teams.is_subset(within_teams),
        }
    }
}

/// The teams of `rows`, each once (Node's `HeldPermissionsUtil.getTeamIdsOfRows`); a row no team
/// gives names none.
fn team_ids_of(rows: &[&UserPermission]) -> BTreeSet<Uuid> {
    rows.iter()
        .filter_map(|row| row.team_id.as_deref())
        .filter_map(|team| Uuid::parse_str(team.trim()).ok())
        .collect()
}

/// The permissions whose allow rows grant an operation (Node's `HeldPermissionsUtil
/// .getGrantingPermissions`): `accepted`, and the table's wildcard unless a block with no labels
/// takes it away.
fn granting_permissions(
    accepted: &[&'static str],
    wildcard: Option<&'static str>,
    held: &HeldPermissions,
) -> Vec<&'static str> {
    let usable = wildcard.filter(|wildcard| !held.blocked.contains(*wildcard));
    accepted.iter().copied().chain(usable).collect()
}

/// What a grant limited to `label_ids` reaches of `table`'s records: those carrying one of the
/// labels, or, of a table without labels of its own, those its own grants so limited reach. `None`
/// when that is every record: the table has nothing to do with labels.
fn carrying_one_of(table: &PgTableDescriptor, label_ids: &[Uuid]) -> Option<ScopePredicate> {
    match label_join_of(table) {
        Some((join_table, source_fk, target_fk)) => Some(ScopePredicate::HasAnyLabel {
            join_table,
            source_fk,
            target_fk,
            label_ids: label_ids.to_vec(),
        }),
        None => granted_labels_condition_for_unlabelled(table, label_ids),
    }
}

/// Node's `AccessControlPermission.getColumnsKeptToLabels`, of one column or relation's read
/// permissions: what the caller's grants that read it reach, when they are limited to labels that
/// leave out some of the records their read of `table` reaches. None of a table that has nothing to
/// do with labels, or of a caller in no project.
fn kept_to_labels_for_permissions(
    table: &PgTableDescriptor,
    readers: &[&'static str],
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Option<LabelGrant> {
    if readers.is_empty() || props.normalized_tenant_id().is_none() {
        return None;
    }
    let read = DatabaseRequestType::Read;
    let column_readers =
        granting_permissions(readers, column_wildcard_for(table, read, readers), held);
    let column_grant = LabelGrant::of(&column_readers, held, || is_read_by_owners(table, readers));
    if column_grant.label_ids.is_empty() {
        return None;
    }
    let table_readers = granting_permissions(
        RbacEngine::table_permissions(table, read),
        operational_wildcard_for(table, read),
        held,
    );
    let read_grant = LabelGrant::of(&table_readers, held, || narrows_records(table, read));
    // Not on every record the read keeps to already, nor of a table no label narrows.
    let is_kept = read_grant.label_ids.is_empty() || !read_grant.is_within(&column_grant);
    (is_kept && carrying_one_of(table, &[]).is_some()).then_some(column_grant)
}

/// Node's `AccessControlPermission.getColumnsKeptToLabels`, of one column.
pub(crate) fn kept_to_labels(
    table: &PgTableDescriptor,
    column: &PgColumnDescriptor,
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Option<LabelGrant> {
    let readers = effective_column_permissions(table, column, DatabaseRequestType::Read);
    kept_to_labels_for_permissions(table, &readers, props, held)
}

/// Node's `AccessControlPermission.getColumnsKeptToLabels`, of one relation (`#11429`, `#21314`).
pub(crate) fn kept_to_labels_relation(
    table: &PgTableDescriptor,
    rel: &PgRelationDescriptor,
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Option<LabelGrant> {
    let readers = effective_relation_permissions(table, rel, DatabaseRequestType::Read);
    kept_to_labels_for_permissions(table, &readers, props, held)
}

/// The teams of the caller's rows that grant one of `permissions`, when there are such rows and
/// each is scoped to Owned.
fn owned_only_teams(permissions: &[&str], held: &HeldPermissions) -> Option<BTreeSet<Uuid>> {
    let is_project_wide = |permission: &&str| held.allowed_project_wide.contains(*permission);
    if permissions.iter().any(is_project_wide) {
        return None;
    }
    let granting: Vec<&UserPermission> = held
        .rows
        .iter()
        .filter(|row| row.is_allow_row() && permissions.contains(&row.permission.as_str()))
        .collect();
    let is_owned_only = !granting.is_empty() && granting.iter().all(|row| row.is_owned_scoped());
    is_owned_only.then(|| team_ids_of(&granting))
}

/// Whether the caller's read of `table` reaches a record neither they nor one of `teams` own.
fn reads_past_owners(
    table: &PgTableDescriptor,
    teams: &BTreeSet<Uuid>,
    props: &InteractionProps,
    held: &HeldPermissions,
) -> bool {
    match owned_only_team_ids_held(table, props, DatabaseRequestType::Read, held) {
        // The read reaches records nobody owning them gave the caller.
        None => true,
        // A read held to what the caller owns, by rows of no team: kept to nobody's.
        Some(read_teams) if read_teams.is_empty() => false,
        // The read reaches no record but the ones the column is read on.
        Some(read_teams) => !read_teams.iter().all(|team| teams.contains(team)),
    }
}

/// Whether only those who may change `table`'s records are `readers` of a column: a Runner's key,
/// the address a monitor takes email at.
fn only_changers_read(table: &PgTableDescriptor, readers: &[&str]) -> bool {
    let changers = RbacEngine::table_permissions(table, DatabaseRequestType::Update);
    !readers.is_empty() && readers.iter().all(|reader| changers.contains(reader))
}

/// Whether a grant scoped to Owned reads a column of `readers` only on the records its holders own:
/// any column of a kind such a grant reads only those of, and, of a kind it reads every record of,
/// one only those who may change them read.
fn is_read_by_owners(table: &PgTableDescriptor, readers: &[&str]) -> bool {
    has_owners(table)
        && (narrows_records(table, DatabaseRequestType::Read) || only_changers_read(table, readers))
}

/// Node's `OwnedScopePermission.getColumnsKeptToOwnersWithTeams`, of one column: the teams whose
/// records the caller reads `column` on, beside their own, when it is one only those who may change
/// `table`'s records read, they read it only by grants scoped to Owned, and their read of the table
/// reaches records those grants' teams do not own. None of a table without owners, and none for a
/// caller with a grant over the whole project, or limited to labels, that reads it.
fn kept_to_owners_for_permissions(
    table: &PgTableDescriptor,
    readers: &[&str],
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Option<BTreeSet<Uuid>> {
    if !has_owners(table) || !only_changers_read(table, readers) {
        return None;
    }
    let teams = owned_only_teams(readers, held)?;
    reads_past_owners(table, &teams, props, held).then_some(teams)
}

/// The teams whose records, beside their own, a row handed to the caller holds a column or
/// relation on, when they read it only by grants scoped to Owned: [`kept_to_owners`], and any
/// field of a kind such a grant reads only the owned records of.
fn read_where_owned_for_permissions(
    table: &PgTableDescriptor,
    readers: &[&'static str],
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Option<BTreeSet<Uuid>> {
    if !is_read_by_owners(table, readers) {
        return None;
    }
    let wildcard = column_wildcard_for(table, DatabaseRequestType::Read, readers);
    let teams = owned_only_teams(&granting_permissions(readers, wildcard, held), held)?;
    reads_past_owners(table, &teams, props, held).then_some(teams)
}

/// The teams whose records, beside their own, a row handed to the caller holds `column` on, when
/// they read it only by grants scoped to Owned: [`kept_to_owners`], and any column of a kind such
/// a grant reads only the owned records of. Somebody who sees every network device, and reads the
/// SNMP credentials of what their team owns, is handed no other device's.
pub(crate) fn read_where_owned(
    table: &PgTableDescriptor,
    column: &PgColumnDescriptor,
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Option<BTreeSet<Uuid>> {
    let readers = effective_column_permissions(table, column, DatabaseRequestType::Read);
    read_where_owned_for_permissions(table, &readers, props, held)
}

/// The teams whose records, beside their own, a row handed to the caller holds `rel` on, when
/// they read it only by grants scoped to Owned (`#21314`).
pub(crate) fn read_where_owned_relation(
    table: &PgTableDescriptor,
    rel: &PgRelationDescriptor,
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Option<BTreeSet<Uuid>> {
    let readers = effective_relation_permissions(table, rel, DatabaseRequestType::Read);
    read_where_owned_for_permissions(table, &readers, props, held)
}

fn kept_to_owners(
    table: &PgTableDescriptor,
    column: &PgColumnDescriptor,
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Option<BTreeSet<Uuid>> {
    let readers = effective_column_permissions(table, column, DatabaseRequestType::Read);
    kept_to_owners_for_permissions(table, &readers, props, held)
}

/// Refusal when a related column is kept to owners (`QueryPermission.checkRelationFilterPermission`).
pub(crate) fn kept_to_owners_column_refusal(
    table: &PgTableDescriptor,
    column: &PgColumnDescriptor,
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Option<String> {
    if props.is_root || props.is_master_admin {
        return None;
    }
    kept_to_owners(table, column, props, held).map(|_| kept_to_owners_refusal(table, column))
}

/// Refusal when a related relation is kept to owners (`QueryPermission.checkRelationFilterPermission`).
pub(crate) fn kept_to_owners_relation_refusal(
    table: &PgTableDescriptor,
    rel: &PgRelationDescriptor,
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Option<String> {
    if props.is_root || props.is_master_admin {
        return None;
    }
    let readers = effective_relation_permissions(table, rel, DatabaseRequestType::Read);
    kept_to_owners_for_permissions(table, &readers, props, held).map(|_| {
        let title = rel.title.unwrap_or(rel.property_name);
        let plural = table.plural_name;
        format!(
            "Your access lets you read the {title} only of the {plural} you or your teams own, so you cannot sort or filter {plural} by it."
        )
    })
}

/// What a refusal calls `column`: its title, or its name.
fn title_of(column: &PgColumnDescriptor) -> &'static str {
    column.title.unwrap_or(column.name)
}

/// Node's `OwnedScopePermission.getColumnKeptToOwnersRefusal`, for a column or relation title.
fn kept_to_owners_refusal_for(table: &PgTableDescriptor, title: &str) -> String {
    let plural = table.plural_name;
    format!(
        "Your access lets you read the {title} only of the {plural} you or your teams own, so you cannot sort or filter {plural} by it."
    )
}

/// Node's `OwnedScopePermission.getColumnKeptToOwnersRefusal`.
fn kept_to_owners_refusal(table: &PgTableDescriptor, column: &PgColumnDescriptor) -> String {
    kept_to_owners_refusal_for(table, title_of(column))
}

/// Node's `OwnedScopePermission.getColumnKeptToOwnersGroupRefusal`.
fn kept_to_owners_group_refusal(table: &PgTableDescriptor, column: &PgColumnDescriptor) -> String {
    let (title, plural) = (title_of(column), table.plural_name);
    format!(
        "Your access lets you read the {title} only of the {plural} you or your teams own, so you cannot count {plural} by it."
    )
}

/// Node's `AccessControlPermission.checkSortOnColumnsKeptToLabels` refusal, for a column or
/// relation title.
fn kept_to_labels_refusal_for(table: &PgTableDescriptor, title: &str) -> String {
    let plural = table.plural_name;
    format!(
        "Your access lets you read the {title} only of the {plural} carrying some labels, so you cannot sort {plural} by it."
    )
}

/// Read permissions and display title of a table's scalar column or relation named `name`.
fn field_read_permissions_and_title(
    table: &PgTableDescriptor,
    name: &str,
) -> Option<(Vec<&'static str>, &'static str)> {
    let read = DatabaseRequestType::Read;
    if let Some(column) = find_column(table, name) {
        return Some((
            effective_column_permissions(table, column, read),
            title_of(column),
        ));
    }
    let rel = find_relation(table, name)?;
    Some((
        effective_relation_permissions(table, rel, read),
        rel.title.unwrap_or(rel.property_name),
    ))
}

/// Why a read of `table` may not be put in the order `sort` asks for: the first column or relation
/// it orders by that the caller reads only on the records they or their teams own, or else the
/// first they read only on the records carrying some labels (Node's
/// `checkSortOnColumnsKeptToOwners`, then `checkSortOnColumnsKeptToLabels`). `None` when nothing
/// it orders by is kept so.
pub(crate) fn sort_refusal(
    table: &PgTableDescriptor,
    sort: &Map<String, Value>,
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Option<String> {
    if props.is_root || props.is_master_admin {
        return None;
    }
    let ordered: Vec<(Vec<&'static str>, &'static str)> = sort
        .iter()
        .filter(|(_, order)| !order.is_null())
        .filter_map(|(name, _)| field_read_permissions_and_title(table, name))
        .collect();
    if let Some((_, title)) = ordered.iter().find(|(readers, _)| {
        read_where_owned_for_permissions(table, readers, props, held).is_some()
    }) {
        return Some(kept_to_owners_refusal_for(table, title));
    }
    ordered
        .iter()
        .find(|(readers, _)| kept_to_labels_for_permissions(table, readers, props, held).is_some())
        .map(|(_, title)| kept_to_labels_refusal_for(table, title))
}

/// Why a count of `table` may not be grouped by `columns`: the first of them the caller reads only on
/// the records they or their teams own, whose groups would say what it holds on every other record
/// (Node's `DatabaseService.countByGroup`). A column read on fewer records by labels narrows the
/// count to those records instead ([`query_narrowing`]). `None` when no column grouped by is kept so.
pub(crate) fn group_refusal<'a>(
    table: &PgTableDescriptor,
    columns: impl IntoIterator<Item = &'a PgColumnDescriptor>,
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Option<String> {
    if props.is_root || props.is_master_admin {
        return None;
    }
    columns
        .into_iter()
        .find(|column| kept_to_owners(table, column, props, held).is_some())
        .map(|column| kept_to_owners_group_refusal(table, column))
}

/// The columns of its own record a query compares (Node's `QueryColumnsCompared.getColumns`),
/// each once: its keys, and for a filter whose key is no column, the fields of a free-text search,
/// the columns each group of a filter of several groups compares, and the relations a filter by
/// linked records names. A filter by owners compares none: it reads the owner tables.
fn columns_compared<'a>(query: &'a Map<String, Value>, named: &mut BTreeSet<&'a str>) {
    for (key, value) in query {
        match value.get("_type").and_then(Value::as_str) {
            Some("MultiSearch") => {
                let fields = value.get("fields").and_then(Value::as_array);
                named.extend(fields.into_iter().flatten().filter_map(Value::as_str));
            }
            Some("FilterGroups") => {
                let groups = value.get("groups").and_then(Value::as_array);
                for group in groups.into_iter().flatten().filter_map(Value::as_object) {
                    columns_compared(group, named);
                }
            }
            Some("LinkedTo") => {
                let relations = value.get("relations").and_then(Value::as_object);
                for relation in relations.into_iter().flat_map(Map::keys) {
                    named.insert(relation);
                }
            }
            Some("OwnedBy") => {}
            _ => {
                named.insert(key);
            }
        }
    }
}

fn label_grant_predicate(
    table: &PgTableDescriptor,
    readers: &[&'static str],
    props: &InteractionProps,
    held: &HeldPermissions,
    owned_by: &impl Fn(BTreeSet<Uuid>) -> ScopePredicate,
) -> Option<ScopePredicate> {
    let grant = kept_to_labels_for_permissions(table, readers, props, held)?;
    let label_ids: Vec<Uuid> = grant.label_ids.into_iter().collect();
    let carrying = carrying_one_of(table, &label_ids)?;
    Some(match grant.owned_team_ids {
        None => carrying,
        Some(teams) => ScopePredicate::Or(vec![carrying, owned_by(teams)]),
    })
}

/// What a query on `table` filtered by `query` is narrowed to beside its own grants: for each
/// column the query compares that the caller reads on fewer records than their read reaches, the
/// records they read it on - for a read, update, or delete, those they or that column's teams own,
/// or those carrying one of its labels (and those its owned grants reach beside them). A match on
/// such a column says what it holds on the records it is left out of (Node's
/// `BasePermission.addRecordScopeToQuery`, by
/// `OwnedScopePermission.getTeamListsOfColumnsKeptToOwnersNamed`, and `AccessControlPermission
/// .getLabelGrantsForQuery`).
pub(crate) fn query_narrowing(
    table: &PgTableDescriptor,
    query: &Map<String, Value>,
    props: &InteractionProps,
    held: &HeldPermissions,
    op: DatabaseRequestType,
) -> Vec<ScopePredicate> {
    if props.is_root || props.is_master_admin {
        return Vec::new();
    }
    if !matches!(
        op,
        DatabaseRequestType::Read | DatabaseRequestType::Update | DatabaseRequestType::Delete
    ) {
        return Vec::new();
    }
    let mut compared = BTreeSet::new();
    columns_compared(query, &mut compared);
    let user = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok());
    let owned_by = |teams: BTreeSet<Uuid>| {
        owned_records_condition(table, props, op, user, teams.into_iter().collect())
    };
    let mut predicates = Vec::new();
    for (readers, _) in compared
        .iter()
        .filter_map(|name| field_read_permissions_and_title(table, name))
    {
        let predicate =
            if let Some(teams) = read_where_owned_for_permissions(table, &readers, props, held) {
                Some(owned_by(teams))
            } else {
                label_grant_predicate(table, &readers, props, held, &owned_by)
            };
        if let Some(predicate) = predicate {
            if !predicates.contains(&predicate) {
                predicates.push(predicate);
            }
        }
    }
    predicates
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use crate::props::{PermissionScope, UserTenantAccessPermission};
    use ou_schema_ir::pg_tables;
    use serde_json::json;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const TEAM: &str = "22222222-2222-4222-8222-222222222222";
    const OTHER_TEAM: &str = "33333333-3333-4333-8333-333333333333";
    const PAYMENTS: &str = "44444444-4444-4444-8444-444444444444";
    const SEARCH: &str = "55555555-5555-4555-8555-555555555555";
    const USER: &str = "66666666-6666-4666-8666-666666666666";

    /// The address a monitor takes email at: read only by those who may edit monitors.
    const ADDRESS: &str = "incomingEmailCustomLocalPart";

    fn monitor() -> Result<&'static PgTableDescriptor, Box<dyn std::error::Error>> {
        Ok(find_table("Monitor").ok_or("no Monitor table")?)
    }

    /// Somebody in `PROJECT` holding `rows`.
    fn caller(rows: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps::for_user(USER, Some(PROJECT));
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    fn held(props: &InteractionProps) -> HeldPermissions {
        RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref())
    }

    fn on_label(permission: &str, label: &str) -> UserPermission {
        UserPermission::allow(permission)
            .with_labels([label])
            .with_scope(PermissionScope::Labels)
            .with_team(TEAM, None::<String>)
    }

    fn owned(permission: &str, team: &str) -> UserPermission {
        UserPermission::allow(permission)
            .with_scope(PermissionScope::Owned)
            .with_team(team, None::<String>)
    }

    fn sort_by(column: &str) -> Map<String, Value> {
        json!({ column: "ASC" })
            .as_object()
            .cloned()
            .unwrap_or_default()
    }

    fn refusal_of(rows: Vec<UserPermission>, column: &str) -> TestResult<Option<String>> {
        let props = caller(rows);
        Ok(sort_refusal(
            monitor()?,
            &sort_by(column),
            &props,
            &held(&props),
        ))
    }

    #[test]
    fn an_order_by_a_column_read_on_fewer_labels_than_the_records_is_refused() -> TestResult {
        let refusal = refusal_of(
            vec![
                UserPermission::allow("Viewer"),
                on_label("EditProjectMonitor", PAYMENTS),
            ],
            ADDRESS,
        )?;
        assert_eq!(
            refusal.as_deref(),
            Some(
                "Your access lets you read the Incoming Email Custom Address only of the Monitors carrying some labels, so you cannot sort Monitors by it."
            )
        );
        // The columns the Viewer reads on every monitor stay orderable.
        let props = caller(vec![
            UserPermission::allow("Viewer"),
            on_label("EditProjectMonitor", PAYMENTS),
        ]);
        assert_eq!(
            sort_refusal(monitor()?, &sort_by("name"), &props, &held(&props)),
            None
        );
        Ok(())
    }

    #[test]
    fn an_order_is_refused_only_where_the_read_reaches_further_than_the_column() -> TestResult {
        // The read and the column keep to the same label: every record read shows the column.
        let same = refusal_of(
            vec![
                on_label("ReadProjectMonitor", PAYMENTS),
                on_label("EditProjectMonitor", PAYMENTS),
            ],
            ADDRESS,
        )?;
        assert_eq!(same, None);
        // A read of two labels, the column on one of them: the other label's records leave it out.
        let narrower = refusal_of(
            vec![
                on_label("ReadProjectMonitor", PAYMENTS),
                on_label("ReadProjectMonitor", SEARCH),
                on_label("EditProjectMonitor", PAYMENTS),
            ],
            ADDRESS,
        )?;
        assert!(narrower.is_some_and(|refusal| refusal.contains("carrying some labels")));
        // A grant over the whole project that reads the column reads it everywhere.
        let everywhere = refusal_of(
            vec![
                UserPermission::allow("Viewer"),
                UserPermission::allow("EditProjectMonitor"),
                on_label("EditProjectMonitor", PAYMENTS),
            ],
            ADDRESS,
        )?;
        assert_eq!(everywhere, None);
        Ok(())
    }

    #[test]
    fn an_order_by_a_column_read_only_on_owned_records_is_refused() -> TestResult {
        let refusal = refusal_of(
            vec![
                UserPermission::allow("Viewer"),
                owned("EditProjectMonitor", TEAM),
            ],
            ADDRESS,
        )?;
        assert_eq!(
            refusal.as_deref(),
            Some(
                "Your access lets you read the Incoming Email Custom Address only of the Monitors you or your teams own, so you cannot sort or filter Monitors by it."
            )
        );
        Ok(())
    }

    fn group_refusal_of(rows: Vec<UserPermission>, column: &str) -> TestResult<Option<String>> {
        let props = caller(rows);
        let table = monitor()?;
        let column = find_column(table, column).ok_or("no such column")?;
        Ok(group_refusal(table, [column], &props, &held(&props)))
    }

    #[test]
    fn a_count_grouped_by_a_column_read_only_on_owned_records_is_refused() -> TestResult {
        // Read only on the monitors the caller's team owns: groups by it would say what it holds
        // on every other monitor.
        let refusal = group_refusal_of(
            vec![
                UserPermission::allow("Viewer"),
                owned("EditProjectMonitor", TEAM),
            ],
            ADDRESS,
        )?;
        assert_eq!(
            refusal.as_deref(),
            Some(
                "Your access lets you read the Incoming Email Custom Address only of the Monitors you or your teams own, so you cannot count Monitors by it."
            )
        );
        // Read on the monitors of some labels: the count is narrowed to those instead.
        let on_labels = group_refusal_of(
            vec![
                UserPermission::allow("Viewer"),
                on_label("EditProjectMonitor", PAYMENTS),
            ],
            ADDRESS,
        )?;
        assert_eq!(on_labels, None);
        // Read on every monitor, or a column everybody reading monitors reads: counted.
        let everywhere = group_refusal_of(
            vec![
                UserPermission::allow("Viewer"),
                UserPermission::allow("EditProjectMonitor"),
            ],
            ADDRESS,
        )?;
        assert_eq!(everywhere, None);
        let by_type = group_refusal_of(
            vec![
                UserPermission::allow("Viewer"),
                owned("EditProjectMonitor", TEAM),
            ],
            "monitorType",
        )?;
        assert_eq!(by_type, None);
        // The server and a server admin read everything.
        let mut root = caller(vec![owned("EditProjectMonitor", TEAM)]);
        root.is_root = true;
        let address = find_column(monitor()?, ADDRESS).ok_or("no such column")?;
        assert_eq!(
            group_refusal(monitor()?, [address], &root, &held(&root)),
            None
        );
        Ok(())
    }

    #[test]
    fn an_order_is_left_alone_where_the_read_keeps_to_the_records_owned_already() -> TestResult {
        // Read and edited only as an owner, by the same team: the column is on every record read.
        let same = refusal_of(
            vec![
                owned("ReadProjectMonitor", TEAM),
                owned("EditProjectMonitor", TEAM),
            ],
            ADDRESS,
        )?;
        assert_eq!(same, None);
        // Read through two teams' records, edited through one of them: the other's leave it out.
        let wider = refusal_of(
            vec![
                owned("ReadProjectMonitor", TEAM),
                owned("ReadProjectMonitor", OTHER_TEAM),
                owned("EditProjectMonitor", TEAM),
            ],
            ADDRESS,
        )?;
        assert!(wider.is_some_and(|refusal| refusal.contains("you or your teams own")));
        Ok(())
    }

    #[test]
    fn the_server_a_server_admin_and_a_null_order_are_never_refused() -> TestResult {
        let rows = vec![
            UserPermission::allow("Viewer"),
            owned("EditProjectMonitor", TEAM),
        ];
        for who in ["root", "admin"] {
            let mut props = caller(rows.clone());
            props.is_root = who == "root";
            props.is_master_admin = who == "admin";
            let refusal = sort_refusal(monitor()?, &sort_by(ADDRESS), &props, &held(&props));
            assert_eq!(refusal, None, "{who}");
        }
        let props = caller(rows);
        let unordered = json!({ ADDRESS: null })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            sort_refusal(monitor()?, &unordered, &props, &held(&props)),
            None
        );
        Ok(())
    }

    #[test]
    fn a_query_compares_its_keys_and_the_columns_its_filter_shapes_name() {
        let query = json!({
            "name": "api",
            "description": { "_type": "Search", "value": "x" },
            "anything": { "_type": "MultiSearch", "fields": ["name", ADDRESS], "value": "x" },
            "groups": { "_type": "FilterGroups", "groups": [
                { "monitorType": "Manual" },
                { "slug": "x", "name": "y" },
            ] },
            "linked": { "_type": "LinkedTo", "relations": { "labels": ["x"] } },
            "owners": { "_type": "OwnedBy", "userIds": ["x"] },
        });
        let query = query.as_object().cloned().unwrap_or_default();
        let mut compared = BTreeSet::new();
        columns_compared(&query, &mut compared);
        let expected = [
            ADDRESS,
            "description",
            "labels",
            "monitorType",
            "name",
            "slug",
        ];
        assert_eq!(compared, expected.into());
    }

    fn narrowing_of(rows: Vec<UserPermission>, query: Value) -> TestResult<Vec<ScopePredicate>> {
        let props = caller(rows);
        let query = query.as_object().cloned().unwrap_or_default();
        Ok(query_narrowing(
            monitor()?,
            &query,
            &props,
            &held(&props),
            DatabaseRequestType::Read,
        ))
    }

    #[test]
    fn label_restricted_column_filter_narrows_update_and_delete() -> TestResult {
        let engine = RbacEngine::default();
        let table = monitor()?;
        let by_address = json!({ ADDRESS: "desk" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let by_name = json!({ "name": "api" })
            .as_object()
            .cloned()
            .unwrap_or_default();

        // Caller reads and deletes every monitor in the project, but only reads `ADDRESS` on
        // monitors carrying `PAYMENTS` (via label-scoped EditProjectMonitor).
        let delete_caller = caller(vec![
            UserPermission::allow("Viewer"),
            UserPermission::allow("DeleteProjectMonitor"),
            on_label("EditProjectMonitor", PAYMENTS),
        ]);
        let delete_checked = engine.check_query_permissions(
            table,
            &by_address,
            None,
            None,
            &delete_caller,
            DatabaseRequestType::Delete,
            None,
        )?;
        assert!(
            delete_checked.branches.iter().all(|branch| {
                branch.scope_predicates.iter().any(|pred| {
                    matches!(pred, ScopePredicate::HasAnyLabel { label_ids, .. }
                        if label_ids.iter().map(Uuid::to_string).collect::<Vec<_>>() == [PAYMENTS])
                })
            }),
            "delete filtered by label-restricted column must narrow to PAYMENTS: {:?}",
            delete_checked.branches
        );

        // Filtering a delete by a column readable across the whole project adds no label narrowing.
        let delete_by_name = engine.check_query_permissions(
            table,
            &by_name,
            None,
            None,
            &delete_caller,
            DatabaseRequestType::Delete,
            None,
        )?;
        assert!(
            delete_by_name
                .branches
                .iter()
                .all(|branch| branch.scope_predicates.is_empty()),
            "delete filtered by project-wide readable column should not narrow by label: {:?}",
            delete_by_name.branches
        );

        // Label-restricted column filter narrows Update queries too.
        let update_narrowing = query_narrowing(
            table,
            &by_address,
            &delete_caller,
            &held(&delete_caller),
            DatabaseRequestType::Update,
        );
        assert!(
            matches!(update_narrowing.as_slice(), [ScopePredicate::HasAnyLabel { label_ids, .. }]
                if label_ids.iter().map(Uuid::to_string).collect::<Vec<_>>() == [PAYMENTS]),
            "update filtered by label-restricted column must narrow to PAYMENTS: {update_narrowing:?}"
        );

        // Full check_update_permission carries the same label predicate through into branches.
        let update_caller = caller(vec![
            UserPermission::allow("Viewer"),
            on_label("EditProjectMonitor", PAYMENTS),
        ]);
        let patch = json!({ "name": "renamed" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let update_checked =
            engine.check_update_permission(table, &by_address, &patch, &update_caller)?;
        assert!(
            update_checked.branches.iter().all(|branch| {
                branch.scope_predicates.iter().any(|pred| {
                    matches!(pred, ScopePredicate::HasAnyLabel { label_ids, .. }
                        if label_ids.iter().map(Uuid::to_string).collect::<Vec<_>>() == [PAYMENTS])
                })
            }),
            "{:?}",
            update_checked.branches
        );
        Ok(())
    }

    #[test]
    fn a_filter_on_a_column_read_on_fewer_records_reaches_only_those() -> TestResult {
        let by_address = json!({ ADDRESS: "desk" });
        let on_payments = narrowing_of(
            vec![
                UserPermission::allow("Viewer"),
                on_label("EditProjectMonitor", PAYMENTS),
            ],
            by_address.clone(),
        )?;
        assert!(
            matches!(on_payments.as_slice(), [ScopePredicate::HasAnyLabel { label_ids, .. }]
                if label_ids.iter().map(Uuid::to_string).collect::<Vec<_>>() == [PAYMENTS]),
            "{on_payments:?}"
        );
        let owned_only = narrowing_of(
            vec![
                UserPermission::allow("Viewer"),
                owned("EditProjectMonitor", TEAM),
            ],
            by_address.clone(),
        )?;
        assert!(
            matches!(owned_only.as_slice(), [ScopePredicate::OwnedByGrant { grant_team_ids, .. }]
                if grant_team_ids.iter().map(Uuid::to_string).collect::<Vec<_>>() == [TEAM]),
            "{owned_only:?}"
        );
        // Nothing narrows a filter on a column read wherever the read reaches.
        let everywhere = narrowing_of(
            vec![
                UserPermission::allow("Viewer"),
                UserPermission::allow("EditProjectMonitor"),
            ],
            by_address.clone(),
        )?;
        assert_eq!(everywhere, Vec::new());
        let same_labels = narrowing_of(
            vec![
                on_label("ReadProjectMonitor", PAYMENTS),
                on_label("EditProjectMonitor", PAYMENTS),
            ],
            by_address,
        )?;
        assert_eq!(same_labels, Vec::new());
        let by_name = narrowing_of(
            vec![
                UserPermission::allow("Viewer"),
                on_label("EditProjectMonitor", PAYMENTS),
            ],
            json!({ "name": "api" }),
        )?;
        assert_eq!(by_name, Vec::new());
        Ok(())
    }

    #[test]
    fn a_filter_on_a_relation_kept_to_labels_or_owners_narrows_the_read() -> TestResult {
        let probe = find_table("Probe").ok_or("no Probe table")?;
        let narrow = |rows: Vec<UserPermission>, query: Value| -> Vec<ScopePredicate> {
            let props = caller(rows);
            let query = query.as_object().cloned().unwrap_or_default();
            query_narrowing(
                probe,
                &query,
                &props,
                &held(&props),
                DatabaseRequestType::Read,
            )
        };

        // `Probe.labels` is read by `ReadProjectProbe` (not `ReadProjectMonitor`), so a caller who
        // reads every probe via `ReadProjectMonitor` and `ReadProjectProbe` on one label must be
        // narrowed to that label when filtering via `LinkedTo` or directly on `labels` (#11429,
        // #21314).
        let by_linked_labels = json!({
            "linkedTo": {
                "_type": "LinkedTo",
                "match": "AnyOf",
                "relations": { "labels": [SEARCH] },
            }
        });
        let by_direct_labels = json!({ "labels": [SEARCH] });
        let label_rows = vec![
            UserPermission::allow("ReadProjectMonitor"),
            on_label("ReadProjectProbe", PAYMENTS),
        ];
        for query in [by_linked_labels.clone(), by_direct_labels] {
            let narrowed = narrow(label_rows.clone(), query);
            assert!(
                matches!(narrowed.as_slice(), [ScopePredicate::HasAnyLabel { label_ids, .. }]
                    if label_ids.iter().map(Uuid::to_string).collect::<Vec<_>>() == [PAYMENTS]),
                "{narrowed:?}"
            );
        }
        // Project-wide `ReadProjectProbe` reads `Probe.labels` everywhere: no extra narrowing.
        assert_eq!(
            narrow(
                vec![
                    UserPermission::allow("ReadProjectMonitor"),
                    UserPermission::allow("ReadProjectProbe"),
                ],
                by_linked_labels,
            ),
            Vec::new()
        );

        // `Probe.createdByUser` is read only by `ProjectOwner`; a label-scoped grant narrows
        // filters on it to those labels, and `sort_refusal` refuses ordering by it.
        let by_linked_creator = json!({
            "linkedTo": {
                "_type": "LinkedTo",
                "match": "AnyOf",
                "relations": { "createdByUser": [USER] },
            }
        });
        let by_direct_creator = json!({ "createdByUser": USER });
        let label_creator_rows = vec![
            UserPermission::allow("ReadProjectMonitor"),
            on_label("ProjectOwner", PAYMENTS),
        ];
        for query in [by_linked_creator, by_direct_creator] {
            let narrowed = narrow(label_creator_rows.clone(), query);
            assert!(
                matches!(narrowed.as_slice(), [ScopePredicate::HasAnyLabel { label_ids, .. }]
                    if label_ids.iter().map(Uuid::to_string).collect::<Vec<_>>() == [PAYMENTS]),
                "{narrowed:?}"
            );
        }

        // `StatusPageSSO.createdByUser` under an Owned-scoped `ReadStatusPageSSO` grant (with
        // project-wide `Viewer`) is withheld outside the caller's owned status pages, narrows
        // `LinkedTo`/direct filters, and refuses sorting.
        let sso = find_table("StatusPageSSO").ok_or("no StatusPageSSO table")?;
        let owned_sso_props = caller(vec![
            UserPermission::allow("Viewer"),
            owned("ReadStatusPageSSO", TEAM),
        ]);
        let sso_creator_rel =
            find_relation(sso, "createdByUser").ok_or("StatusPageSSO.createdByUser")?;
        let owned_teams = read_where_owned_relation(
            sso,
            sso_creator_rel,
            &owned_sso_props,
            &held(&owned_sso_props),
        );
        assert_eq!(
            owned_teams.map(|teams| teams
                .into_iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()),
            Some(vec![TEAM.to_string()])
        );
        let sso_narrowed = query_narrowing(
            sso,
            json!({
                "linkedTo": {
                    "_type": "LinkedTo",
                    "match": "AnyOf",
                    "relations": { "createdByUser": [USER] },
                }
            })
            .as_object()
            .ok_or("sso query object")?,
            &owned_sso_props,
            &held(&owned_sso_props),
            DatabaseRequestType::Read,
        );
        assert!(
            matches!(sso_narrowed.as_slice(), [ScopePredicate::InOwnedRecords { column, grant_team_ids, .. }]
                if column == "statusPageId"
                    && grant_team_ids.iter().map(Uuid::to_string).collect::<Vec<_>>() == [TEAM]),
            "{sso_narrowed:?}"
        );
        assert!(sort_refusal(
            sso,
            &sort_by("createdByUser"),
            &owned_sso_props,
            &held(&owned_sso_props)
        )
        .is_some_and(|msg| msg.contains("you or your teams own")));

        // Owner-gated changer-only relation permissions narrow through the shared helper too.
        let owner_changer_props = caller(vec![
            UserPermission::allow("Viewer"),
            owned("EditProjectMonitor", TEAM),
        ]);
        let owner_changer_teams = kept_to_owners_for_permissions(
            monitor()?,
            &["EditProjectMonitor"],
            &owner_changer_props,
            &held(&owner_changer_props),
        );
        assert_eq!(
            owner_changer_teams.map(|teams| teams
                .into_iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()),
            Some(vec![TEAM.to_string()])
        );

        // `sort_refusal` refuses ordering by a relation kept to labels too.
        let props_label = caller(label_rows);
        assert!(
            sort_refusal(probe, &sort_by("labels"), &props_label, &held(&props_label))
                .is_some_and(|msg| msg.contains("carrying some labels"))
        );
        let props_creator_label = caller(label_creator_rows);
        assert!(sort_refusal(
            probe,
            &sort_by("createdByUser"),
            &props_creator_label,
            &held(&props_creator_label)
        )
        .is_some_and(|msg| msg.contains("carrying some labels")));
        Ok(())
    }

    #[test]
    fn query_narrowing_applies_owned_column_scope_on_update_and_delete() -> TestResult {
        let monitor = monitor()?;
        let props = caller(vec![
            UserPermission::allow("Viewer"),
            UserPermission::allow("DeleteProjectMonitor"),
            owned("EditProjectMonitor", TEAM),
        ]);
        let held_perms = held(&props);

        let queries = [
            json!({ ADDRESS: "secret-prefix" }),
            json!({
                "search": { "_type": "MultiSearch", "fields": [ADDRESS], "value": "secret" }
            }),
            json!({
                "groups": { "_type": "FilterGroups", "groups": [{ ADDRESS: "secret" }] }
            }),
        ];
        for op in [
            DatabaseRequestType::Read,
            DatabaseRequestType::Update,
            DatabaseRequestType::Delete,
        ] {
            for query in &queries {
                let narrowed = query_narrowing(
                    monitor,
                    query.as_object().ok_or("query object")?,
                    &props,
                    &held_perms,
                    op,
                );
                assert!(
                    matches!(
                        narrowed.as_slice(),
                        [ScopePredicate::OwnedByGrant { grant_team_ids, .. }]
                            if grant_team_ids.iter().map(Uuid::to_string).collect::<Vec<_>>() == [TEAM]
                    ),
                    "op={op:?} query={query} narrowed={narrowed:?}"
                );
            }
        }

        // Owned-scoped relation filter narrows Update and Delete too.
        let sso = find_table("StatusPageSSO").ok_or("no StatusPageSSO table")?;
        let sso_props = caller(vec![
            UserPermission::allow("Viewer"),
            UserPermission::allow("DeleteStatusPageSSO"),
            owned("ReadStatusPageSSO", TEAM),
        ]);
        let sso_held = held(&sso_props);
        let by_creator = json!({
            "linkedTo": {
                "_type": "LinkedTo",
                "match": "AnyOf",
                "relations": { "createdByUser": [USER] },
            }
        });
        for op in [DatabaseRequestType::Update, DatabaseRequestType::Delete] {
            let narrowed = query_narrowing(
                sso,
                by_creator.as_object().ok_or("sso query")?,
                &sso_props,
                &sso_held,
                op,
            );
            assert!(
                matches!(
                    narrowed.as_slice(),
                    [ScopePredicate::InOwnedRecords { column, grant_team_ids, .. }]
                        if column == "statusPageId"
                            && grant_team_ids.iter().map(Uuid::to_string).collect::<Vec<_>>() == [TEAM]
                ),
                "op={op:?} narrowed={narrowed:?}"
            );
        }
        Ok(())
    }

    /// What a job ran is read by fewer than the job itself, and a job carries no labels but those
    /// of the Runner and the cluster it names. Somebody who may read the script on a label reads it
    /// on the jobs a grant of the jobs on that label reaches, and on no other.
    #[test]
    fn a_column_of_a_table_without_labels_is_read_by_the_labels_of_what_a_record_names(
    ) -> TestResult {
        let job = find_table("RunnerJob").ok_or("no RunnerJob table")?;
        let read = DatabaseRequestType::Read;
        let narrowing = |rows: Vec<UserPermission>, column: &str| {
            let props = caller(rows);
            let query = json!({ column: "deploy" });
            let query = query.as_object().cloned().unwrap_or_default();
            query_narrowing(job, &query, &props, &held(&props), read)
        };
        let order = |rows: Vec<UserPermission>, column: &str| {
            let props = caller(rows);
            sort_refusal(job, &sort_by(column), &props, &held(&props))
        };
        let everyone_and_payments = || {
            vec![
                UserPermission::allow("Viewer"),
                on_label("ProjectMember", PAYMENTS),
            ]
        };
        let payments = || vec![on_label("ProjectMember", PAYMENTS)];
        let of_payments = {
            let props = caller(payments());
            RbacEngine::own_record_scope_predicates(job, &props, read, &held(&props))
        };
        assert_eq!(of_payments.len(), 1, "{of_payments:?}");
        for column in ["script", "output", "payload"] {
            assert_eq!(narrowing(everyone_and_payments(), column), of_payments);
            assert!(order(everyone_and_payments(), column).is_some(), "{column}");
        }
        assert_eq!(
            order(everyone_and_payments(), "script").as_deref(),
            Some(
                "Your access lets you read the Script only of the Runner Jobs carrying some labels, so you cannot sort Runner Jobs by it."
            )
        );
        // Everybody who reads the jobs reads their state.
        assert_eq!(narrowing(everyone_and_payments(), "status"), Vec::new());
        assert_eq!(order(everyone_and_payments(), "status"), None);
        // Nothing is left out where the jobs are read on that label alone, or the script on all.
        let everywhere = || vec![UserPermission::allow("ProjectMember")];
        for rows in [payments(), everywhere()] {
            assert_eq!(narrowing(rows.clone(), "script"), Vec::new(), "{rows:?}");
            assert_eq!(order(rows.clone(), "script"), None, "{rows:?}");
        }
        // A sign-on provider of the project is about nothing that carries labels: a grant on a
        // label reads all of it.
        let sso = find_table("ProjectSSO").ok_or("no ProjectSSO table")?;
        let props = caller(vec![
            UserPermission::allow("Viewer"),
            on_label("ReadProjectSSO", PAYMENTS),
        ]);
        assert_eq!(
            sort_refusal(sso, &sort_by("issuerURL"), &props, &held(&props)),
            None
        );
        Ok(())
    }

    /// A Runner's key is its owners' to read, though a grant scoped to Owned reads every Runner:
    /// one team's grant on a label beside another's on what it owns reads the key on those Runners
    /// together, and on no other.
    #[test]
    fn a_column_of_its_owners_is_read_by_a_label_and_by_an_owner_together() -> TestResult {
        let runner = find_table("Runner").ok_or("no Runner table")?;
        let key = find_column(runner, "key").ok_or("no key column")?;
        let props = caller(vec![
            UserPermission::allow("Viewer"),
            on_label("RunbookAdmin", PAYMENTS),
            owned("RunbookAdmin", OTHER_TEAM),
        ]);
        let held_perms = held(&props);
        assert_eq!(
            kept_to_labels(runner, key, &props, &held_perms),
            Some(LabelGrant {
                label_ids: BTreeSet::from([Uuid::parse_str(PAYMENTS)?]),
                owned_team_ids: Some(BTreeSet::from([Uuid::parse_str(OTHER_TEAM)?])),
            })
        );
        let by_key = json!({ "key": "secret" });
        let narrowed = query_narrowing(
            runner,
            by_key.as_object().ok_or("query object")?,
            &props,
            &held_perms,
            DatabaseRequestType::Read,
        );
        assert!(
            matches!(narrowed.as_slice(), [ScopePredicate::Or(either)] if matches!(
                either.as_slice(),
                [ScopePredicate::HasAnyLabel { .. }, ScopePredicate::OwnedByGrant { .. }]
            )),
            "{narrowed:?}"
        );
        assert!(sort_refusal(runner, &sort_by("key"), &props, &held_perms).is_some());

        // The version a probe runs is no secret of its owners: scoped to Owned, its permission
        // reads it on every probe.
        let probe = find_table("Probe").ok_or("no Probe table")?;
        let version = find_column(probe, "reportedVersion").ok_or("no reportedVersion column")?;
        let props = caller(vec![
            UserPermission::allow("ReadProjectMonitor"),
            on_label("ReadProjectProbe", PAYMENTS),
            owned("ReadProjectProbe", OTHER_TEAM),
        ]);
        assert_eq!(kept_to_labels(probe, version, &props, &held(&props)), None);
        Ok(())
    }

    /// A read across projects weighs a record by the labels of every project at once
    /// (`ColumnWithholdingPlan`): a record that names nothing with labels meets those of each.
    #[test]
    fn no_table_read_across_projects_goes_by_the_labels_of_what_it_names() {
        let goes_by_others = pg_tables().iter().filter(|table| {
            table.is_multi_tenant_query_allowed
                && table.access_control_column.is_none()
                && granted_labels_condition_for_unlabelled(table, &[]).is_some()
        });
        let names: Vec<&str> = goes_by_others.map(|table| table.table_name).collect();
        assert_eq!(names, Vec::<&str>::new());
    }
}
