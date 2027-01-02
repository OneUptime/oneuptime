//! What a read shows of the records it reaches through a relation, beside the columns every
//! reader of the relation reads (Node's `OwnerOnlyColumnPermission`, `QueryPermission
//! .checkRelationQueryPermission` and `RelatedRecordReach`).
//!
//! - **A person's own contact details** (`is_owner_only_column`: the phone number, address or
//!   device a notification method reaches them at) are selected, filtered or sorted by - on their
//!   own records or through a relation - only by a read whose own query is held to the caller's own
//!   rows ([`is_held_to_caller`]): the related rows are whichever ones that query drags in, so it
//!   is the one that decides. Any other read is refused, never answered without them.
//! - **A column held to its own read** (`relation_readers: "column-readers"`: a data store's
//!   sensitivity and risk score, through the data assets in it) is read on the related records
//!   the caller may read it on themselves ([`related_reach`]): by their grants limited to labels
//!   or scoped to Owned and by their blocks with labels, on the related record and on the record
//!   it is read through. A list leaves it out of the others, and a filter by it - as by any column
//!   of the related record that is no label of the relation's - matches only the records the
//!   caller reads it on, since a match says what the column holds.
//! - **A record of no project**, or of another one (the AI provider, the probe or the AI agent an
//!   installation shares with every project), is told by what a read through the relation shows of
//!   it: a filter and an order by any other column of it, and through a relation of it, find what
//!   they compare on the records of the request's project alone.
//!
//! OneUptime itself and a server admin read and filter by everything.

use crate::metadata::{
    current_user_column, find_column, find_relation, find_table, is_excluded_for_read,
    is_owner_only_column, is_parent_read_optional, operational_wildcard_for, parent_access_rule,
    parent_list_rule, target_table_of,
};
use crate::pending_invitee_profiles::is_account_date_column;
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::{extract_uuid, is_selected, ScopePredicate};
use crate::rbac::{
    column_wildcard_for, effective_column_permissions, effective_relation_permissions,
    is_excluded_for_read_with_props, is_protected, list_conditions, HeldPermissions, RbacEngine,
};
use crate::relation_id;
use crate::service::{PgRow, PgService};
use ou_schema_ir::{PgColumnDescriptor, PgRelationDescriptor, PgTableDescriptor};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

/// Whether `query` holds a read of `table` to the caller's own rows: it names exactly one user in
/// the column saying whose a row is, and that user is the caller (Node's
/// `isQueryPinnedToCurrentUser`). An operator - every user but one, any of a list - never does,
/// nor does a caller who is no user.
pub(crate) fn is_held_to_caller(
    table: &PgTableDescriptor,
    query: &Map<String, Value>,
    props: &InteractionProps,
) -> bool {
    let caller = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok());
    let named = current_user_column(table.table_name)
        .and_then(|column| query.get(column))
        .and_then(|value| extract_uuid(value).ok());
    caller.is_some() && caller == named
}

/// Why a read is refused a person's own contact details when nothing holds it to their own rows
/// (`OwnerOnlyColumnPermission.refusal`): selected, or filtered by.
pub(crate) fn owner_only_refusal(column: &str, table: &PgTableDescriptor) -> DbError {
    DbError::NotAuthorized(format!(
        "You do not have permissions to read {column} on {}. This column belongs to the user it was created for, so it can only be read by a query restricted to your own records.",
        table.singular_name
    ))
}

/// Why they are not read through a relation of somebody else's row
/// (`OwnerOnlyColumnPermission.checkRelationSelect`).
pub(crate) fn owner_only_relation_refusal(
    column: &str,
    related: &PgTableDescriptor,
    relation: &str,
    table: &PgTableDescriptor,
) -> DbError {
    DbError::NotAuthorized(format!(
        "You do not have permissions to read {column} of {} through {relation} on {}. This column belongs to the user it was created for, so it can only be read by a query restricted to your own records.",
        related.singular_name, table.singular_name
    ))
}

/// Why no list is put in order by them (`SortValidator.checkOwnerOnlySort`): by the records' own,
/// or by the ones of the record `through` names, with the relations that reach it.
pub(crate) fn owner_only_sort_refusal(
    column: &str,
    through: Option<(&PgTableDescriptor, &str)>,
) -> DbError {
    let of_the_related = through
        .map(|(related, path)| format!(" of {} through {path}", related.singular_name))
        .unwrap_or_default();
    DbError::NotAuthorized(format!(
        "You do not have permissions to sort on - {column}{of_the_related}. This column belongs to the user it was created for, so a list can be sorted by it only when the query is restricted to your own records."
    ))
}

/// Refuses a read that names one of `table`'s contact details of a person when nothing holds it to
/// the caller's own rows: `names` are what it selects, or what a filter names inside itself.
pub(crate) fn check_owner_only_names<'a>(
    table: &PgTableDescriptor,
    names: impl IntoIterator<Item = &'a str>,
) -> Result<(), DbError> {
    match names
        .into_iter()
        .find(|name| is_owner_only_column(table.table_name, name))
    {
        Some(column) => Err(owner_only_refusal(column, table)),
        None => Ok(()),
    }
}

/// Refuses a filter on `table` by a person's own contact details, by name or through a relation at
/// any depth (`OwnerOnlyColumnPermission.checkQueryPermission`): a match says what they are, one
/// guess at a time. Asked of a query that is not held to the caller's own rows. The columns a
/// search, a group of filters or a filter by linked records names inside itself are held as those
/// are checked ([`RbacEngine`]'s query check).
pub(crate) fn check_owner_only_filter(
    table: &PgTableDescriptor,
    filter: &Map<String, Value>,
) -> Result<(), DbError> {
    for (name, value) in filter {
        if is_owner_only_column(table.table_name, name) {
            return Err(owner_only_refusal(name, table));
        }
        check_owner_only_relation_filter((table, name), value)?;
    }
    Ok(())
}

/// The part of [`check_owner_only_filter`] that follows `relation` of `table`: a filter by the
/// related record, or a list of them.
fn check_owner_only_relation_filter(
    (table, relation): (&PgTableDescriptor, &str),
    value: &Value,
) -> Result<(), DbError> {
    let Some(related) = find_relation(table, relation).and_then(target_table_of) else {
        return Ok(());
    };
    let filters = match value {
        Value::Array(filters) => filters.as_slice(),
        one => std::slice::from_ref(one),
    };
    for filter in filters.iter().filter_map(Value::as_object) {
        for (column, value) in filter {
            if is_owner_only_column(related.table_name, column) {
                return Err(DbError::NotAuthorized(format!(
                    "You do not have permissions to query on {column} of {} through {relation} on {}. This column belongs to the user it was created for, so it can only be queried by a request restricted to your own records.",
                    related.singular_name, table.singular_name
                )));
            }
            check_owner_only_relation_filter((related, column), value)?;
        }
    }
    Ok(())
}

/// Whether a read through a relation to a record of `table` may name `column` of it: a label the
/// record is shown by, its ID and its times (Node's `ModelSchema.isReadableThroughARelation`).
pub fn is_read_through_a_relation(table: &PgTableDescriptor, column: &PgColumnDescriptor) -> bool {
    let has_readers =
        || !effective_column_permissions(table, column, DatabaseRequestType::Read).is_empty();
    !column.hide_column_in_documentation
        && (column.can_read_on_relation_query
            || (is_excluded_for_read(column.name) && has_readers()))
}

/// Whether a sort through a relation to a record of `table` may name `column` of it: one a read
/// through the relation names, except where that says more than its caller may know (a person's
/// own contact details and account dates, a column held to its own read).
pub fn is_sorted_by_through_a_relation(
    table: &PgTableDescriptor,
    column: &PgColumnDescriptor,
) -> bool {
    is_read_through_a_relation(table, column)
        && column.is_sortable()
        && !is_protected(table, column)
        && !is_held_to_its_own_read(column)
        && !is_owner_only_column(table.table_name, column.name)
        && !is_account_date_column(table.table_name, column.name)
}

/// Whether every reader of a relation to the column's record reads it (Node's
/// `RelationReadersUtil.isReadByEveryReaderOfTheRelation`): a label the joined row is shown by.
pub(crate) fn is_read_by_every_reader_of_relation(column: &PgColumnDescriptor) -> bool {
    column.can_read_on_relation_query && column.relation_readers != Some("column-readers")
}

/// Whether a relation reads the column only for who may read it on the related record (Node's
/// `RelationReadersUtil.isHeldToItsOwnRead`).
pub(crate) fn is_held_to_its_own_read(column: &PgColumnDescriptor) -> bool {
    column.can_read_on_relation_query && column.relation_readers == Some("column-readers")
}

/// Where a caller who holds `held` reads `column` of `related`'s records, by the column's own read
/// (Node's `RelatedRecordReach.getReach`): the conditions such a record meets, all of them; none
/// when they read it on every one.
pub(crate) fn related_reach(
    related: &PgTableDescriptor,
    column: &PgColumnDescriptor,
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Vec<ScopePredicate> {
    RelatedReach::new(related, props, held)
        .of_column(column)
        .to_vec()
}

/// Where a caller reads each column and relation of one related table (Node's
/// `RelatedRecordReach.getReach`). They may hold very much, and most columns of a table have the
/// same readers: what the read of the table leaves of its records is worked out once, and what the
/// read of its columns does once for each list of readers.
struct RelatedReach<'a> {
    related: &'a PgTableDescriptor,
    props: &'a InteractionProps,
    held: &'a HeldPermissions,
    /// What the table's own read leaves of its records, and what that of the record they are read
    /// through does. `None` where either leaves none.
    of_the_table: Option<(Vec<ScopePredicate>, Vec<ScopePredicate>)>,
    by_readers: HashMap<Vec<&'static str>, Vec<ScopePredicate>>,
}

impl<'a> RelatedReach<'a> {
    fn new(
        related: &'a PgTableDescriptor,
        props: &'a InteractionProps,
        held: &'a HeldPermissions,
    ) -> Self {
        let readers = related.read_permissions();
        let is_blocked = held.find_table_wide_block(readers).is_some();
        let through_parent = (!is_blocked)
            .then(|| parent_reach(related, props, held))
            .flatten();
        let of_the_table = through_parent.map(|through_parent| {
            let read = DatabaseRequestType::Read;
            let own = RbacEngine::own_record_scope_predicates(related, props, read, held);
            (own, through_parent)
        });
        Self {
            related,
            props,
            held,
            of_the_table,
            by_readers: HashMap::new(),
        }
    }

    fn of_column(&mut self, column: &PgColumnDescriptor) -> &[ScopePredicate] {
        let readers = effective_column_permissions(self.related, column, DatabaseRequestType::Read);
        self.of_readers(readers, column.has_declared_access_control())
    }

    /// The same of a relation of the related records, which a filter follows further.
    fn of_relation(&mut self, relation: &PgRelationDescriptor) -> &[ScopePredicate] {
        let readers =
            effective_relation_permissions(self.related, relation, DatabaseRequestType::Read);
        self.of_readers(readers, relation.has_declared_access_control())
    }

    fn of_readers(
        &mut self,
        mut readers: Vec<&'static str>,
        has_declared_access_control: bool,
    ) -> &[ScopePredicate] {
        if self.props.is_root || self.props.is_master_admin {
            return &[];
        }
        // The table's read and the column/relation's own: a record is read by both, and by neither
        // where the column/relation's is not held.
        if readers.is_empty() && !has_declared_access_control {
            readers = self.related.read_permissions().to_vec();
        }
        let (related, props, held) = (self.related, self.props, self.held);
        let of_the_table = self.of_the_table.as_ref();
        self.by_readers
            .entry(readers)
            .or_insert_with_key(|readers| {
                let read = DatabaseRequestType::Read;
                let wildcard = column_wildcard_for(related, read, readers);
                let Some((own, through_parent)) =
                    of_the_table.filter(|_| held.is_granted_any(readers, wildcard))
                else {
                    return vec![ScopePredicate::False];
                };
                let by = (readers.as_slice(), wildcard);
                let by_column =
                    RbacEngine::record_scope_predicates_by(related, props, read, held, by);
                let mut reach = own.clone();
                for condition in by_column.iter().chain(through_parent) {
                    if !reach.contains(condition) {
                        reach.push(condition.clone());
                    }
                }
                reach
            })
    }
}

/// What the read of the record `related`'s rows are read through leaves of them (Node's
/// `getParentReach`): `None` when the caller may read none of those records.
fn parent_reach(
    related: &PgTableDescriptor,
    props: &InteractionProps,
    held: &HeldPermissions,
) -> Option<Vec<ScopePredicate>> {
    let read = DatabaseRequestType::Read;
    let key = parent_access_rule(related);
    let list = parent_list_rule(related);
    let parent = key
        .as_ref()
        .map(|rule| rule.parent_table.as_str())
        .or_else(|| list.as_ref().map(|rule| rule.parent_table.as_str()))
        .and_then(find_table);
    let Some(parent) = parent else {
        return Some(Vec::new());
    };
    let accepted = parent.read_permissions();
    if held.find_table_wide_block(accepted).is_some() {
        return None;
    }
    if !held.is_granted_any(accepted, operational_wildcard_for(parent, read)) {
        return is_parent_read_optional(related.table_name).then(Vec::new);
    }
    let conditions = RbacEngine::own_record_scope_predicates(parent, props, read, held);
    Some(match (key, list) {
        (Some(rule), _) if !conditions.is_empty() => vec![ScopePredicate::ParentReadable {
            child_fk_column: rule.parent_fk_column,
            parent_table: rule.parent_table,
            parent_predicates: conditions,
        }],
        (None, Some(list)) => list_conditions(&list, conditions),
        _ => Vec::new(),
    })
}

/// Whether any column or relation named in `filter` on `related` requires per-record reach
/// checks for `props` (i.e., is neither always-readable metadata nor readable by every reader
/// of the relation).
pub(crate) fn needs_filter_conditions(
    related: &PgTableDescriptor,
    filter: &Map<String, Value>,
    props: &InteractionProps,
) -> bool {
    if props.is_root || props.is_master_admin {
        return false;
    }
    filter.keys().any(|name| {
        if let Some(column) = find_column(related, name) {
            !is_excluded_for_read_with_props(column.name, props)
                && !is_read_by_every_reader_of_relation(column)
        } else {
            find_relation(related, name)
                .is_some_and(|rel| !is_excluded_for_read_with_props(rel.property_name, props))
        }
    })
}

/// What a filter through a relation to `related` adds beside the caller's own conditions there
/// (Node's `RelatedRecordReach.addToRelationFilters`): for each column or relation it compares
/// that is no label of the relation's, the related records the caller reads it on, by their grants
/// in the project of `props`. Those reach the records of their project: of any other, only what a
/// read through the relation shows is compared.
pub(crate) fn filter_conditions(
    related: &PgTableDescriptor,
    filter: &Map<String, Value>,
    props: &InteractionProps,
) -> Vec<ScopePredicate> {
    if !needs_filter_conditions(related, filter, props) {
        return Vec::new();
    }
    let project = props.normalized_tenant_id();
    let held = RbacEngine::held_permissions_for(props, project.as_deref());
    let mut reach = RelatedReach::new(related, props, &held);
    let of_the_project = related
        .tenant_column
        .zip(project.and_then(|id| Uuid::parse_str(&id).ok()))
        .map(|(column, id)| ScopePredicate::ColumnIs {
            column: column.to_string(),
            id,
        });
    let mut conditions: Vec<ScopePredicate> = Vec::new();
    for name in filter.keys() {
        let (is_shown, reached) = if let Some(column) = find_column(related, name) {
            if is_excluded_for_read_with_props(column.name, props)
                || is_read_by_every_reader_of_relation(column)
            {
                continue;
            }
            (is_held_to_its_own_read(column), reach.of_column(column))
        } else if let Some(relation) = find_relation(related, name) {
            if is_excluded_for_read_with_props(relation.property_name, props) {
                continue;
            }
            (false, reach.of_relation(relation))
        } else {
            continue;
        };
        let of_the_project = of_the_project.as_ref().filter(|_| !is_shown);
        for condition in of_the_project.into_iter().chain(reached) {
            if !conditions.contains(condition) {
                conditions.push(condition.clone());
            }
        }
    }
    conditions
}

/// Which rows of `owners`, the owner table of a kind of record, a filter by owners finds such
/// records by: those `props` read in their project. A match says who owns the record, which a list
/// of the owner rows says of these alone. What their read of the record leaves of them holds
/// already, for that is the record filtered.
pub(crate) fn owner_rows_read(owners: &str, props: &InteractionProps) -> Vec<ScopePredicate> {
    let Some(owners) = find_table(owners).filter(|_| !props.is_root && !props.is_master_admin)
    else {
        return Vec::new();
    };
    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    RbacEngine::own_record_scope_predicates(owners, props, DatabaseRequestType::Read, &held)
}

/// Whether `props` read each column that `filter` compares on every record of `related` that
/// `project` has.
pub(crate) fn reads_every_record(
    related: &PgTableDescriptor,
    filter: &Map<String, Value>,
    props: &InteractionProps,
    project: Uuid,
) -> bool {
    let project = project.to_string();
    let pinned = (props.normalized_tenant_id().as_deref() != Some(project.as_str()))
        .then(|| props.pinned_to_tenant(&project));
    let props = pinned.as_ref().unwrap_or(props);
    let held = RbacEngine::held_permissions_for(props, Some(&project));
    let mut reach = RelatedReach::new(related, props, &held);
    filter.keys().all(|name| {
        find_column(related, name).is_some_and(|column| reach.of_column(column).is_empty())
    })
}

/// The columns a read selects through one relation that the caller reads on some of its records
/// only, with where they read them.
struct KeptColumns {
    relation: &'static str,
    related: &'static PgTableDescriptor,
    /// By where they are read, each reach looked up once.
    kept: Vec<(Vec<ScopePredicate>, Vec<&'static str>)>,
}

/// The columns `select` reads through `table`'s relations that the caller reads on some of the
/// related records only (Node's `getRelatedColumnsKept`).
fn kept_columns(
    table: &PgTableDescriptor,
    select: &Map<String, Value>,
    props: &InteractionProps,
) -> Vec<KeptColumns> {
    let mut relations = Vec::new();
    let mut held = None;
    for (name, nested) in select {
        let Some((relation, nested)) = find_relation(table, name).zip(nested.as_object()) else {
            continue;
        };
        let Some(related) = target_table_of(relation) else {
            continue;
        };
        let held_to_their_own_read: Vec<&PgColumnDescriptor> = nested
            .iter()
            .filter(|(_, selected)| is_selected(selected))
            .filter_map(|(column, _)| find_column(related, column))
            .filter(|column| is_held_to_its_own_read(column))
            .collect();
        if held_to_their_own_read.is_empty() {
            continue;
        }
        let held = held.get_or_insert_with(|| {
            RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref())
        });
        let mut reach = RelatedReach::new(related, props, held);
        let mut kept: Vec<(Vec<ScopePredicate>, Vec<&'static str>)> = Vec::new();
        for column in held_to_their_own_read {
            let reach = reach.of_column(column);
            if reach.is_empty() {
                continue;
            }
            match kept.iter_mut().find(|(known, _)| *known == reach) {
                Some((_, columns)) => columns.push(column.name),
                None => kept.push((reach.to_vec(), vec![column.name])),
            }
        }
        if !kept.is_empty() {
            relations.push(KeptColumns {
                relation: relation.property_name,
                related,
                kept,
            });
        }
    }
    relations
}

/// The records a row read back through `relation`.
fn related_records<'a>(
    row: &'a mut PgRow,
    relation: &str,
) -> Box<dyn Iterator<Item = &'a mut PgRow> + 'a> {
    match row.get_mut(relation) {
        Some(Value::Object(record)) => Box::new(std::iter::once(record)),
        Some(Value::Array(records)) => {
            Box::new(records.iter_mut().filter_map(Value::as_object_mut))
        }
        _ => Box::new(std::iter::empty()),
    }
}

fn id_of(record: &PgRow) -> Option<Uuid> {
    record.get("_id").and_then(|id| extract_uuid(id).ok())
}

impl PgService {
    /// Leaves out of the related records of `rows` each column held to its own read that the
    /// caller does not read there (Node's `withholdRelatedColumnsKept`): the records a reach keeps
    /// are looked up by their ids, once for each reach. In a read across projects each row's
    /// related records are weighed by its own project's grants, and a row read without its project
    /// is left without every such column.
    pub(crate) async fn withhold_related_columns(
        &self,
        table: &PgTableDescriptor,
        select: Option<&Map<String, Value>>,
        props: &InteractionProps,
        rows: &mut [PgRow],
    ) -> Result<(), DbError> {
        let Some(select) = select else {
            return Ok(());
        };
        if props.is_root || props.is_master_admin || rows.is_empty() {
            return Ok(());
        }
        if !props.is_multi_tenant_request {
            let kept = kept_columns(table, select, props);
            return self.withhold_kept_columns(&kept, rows.iter_mut()).await;
        }
        let mut by_project: BTreeMap<Option<String>, Vec<&mut PgRow>> = BTreeMap::new();
        for row in rows.iter_mut() {
            let project = table
                .tenant_column
                .and_then(|column| row.get(column))
                .and_then(relation_id::read)
                .map(|id| id.trim().to_ascii_lowercase());
            by_project.entry(project).or_default().push(row);
        }
        let mut pinned = props.clone();
        for (project, rows) in by_project {
            match project {
                Some(project) => {
                    pinned.pin_to_tenant(&project, props);
                    let kept = kept_columns(table, select, &pinned);
                    self.withhold_kept_columns(&kept, rows.into_iter()).await?;
                }
                None => leave_out_every_held_column(table, select, rows),
            }
        }
        Ok(())
    }

    async fn withhold_kept_columns<'a>(
        &self,
        relations: &[KeptColumns],
        rows: impl Iterator<Item = &'a mut PgRow>,
    ) -> Result<(), DbError> {
        if relations.is_empty() {
            return Ok(());
        }
        let mut rows: Vec<&mut PgRow> = rows.collect();
        for relation in relations {
            let named: BTreeSet<Uuid> = rows
                .iter_mut()
                .flat_map(|row| related_records(row, relation.relation))
                .filter_map(|record| id_of(record))
                .collect();
            let named: Vec<Uuid> = named.into_iter().collect();
            for (reach, columns) in &relation.kept {
                let reached = self
                    .read_seen_ids(relation.related, named.clone(), reach.clone())
                    .await?;
                let records = rows
                    .iter_mut()
                    .flat_map(|row| related_records(row, relation.relation));
                for record in records {
                    if id_of(record).is_none_or(|id| !reached.contains(&id)) {
                        for column in columns {
                            record.remove(*column);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// The related records of rows read without their project, without every column held to its own
/// read: no project's grants say who reads it there.
fn leave_out_every_held_column(
    table: &PgTableDescriptor,
    select: &Map<String, Value>,
    mut rows: Vec<&mut PgRow>,
) {
    let held: HashMap<&'static str, Vec<&'static str>> = select
        .keys()
        .filter_map(|name| find_relation(table, name))
        .filter_map(|relation| Some((relation.property_name, target_table_of(relation)?)))
        .map(|(relation, related)| {
            let held = related
                .columns()
                .iter()
                .filter(|column| is_held_to_its_own_read(column))
                .map(|column| column.name)
                .collect();
            (relation, held)
        })
        .collect();
    for row in &mut rows {
        for (relation, columns) in &held {
            for record in related_records(row, relation) {
                for column in columns {
                    record.remove(*column);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::{PermissionScope, UserPermission, UserTenantAccessPermission};
    use crate::service::{InMemoryPgExecutor, PgServiceConfig};
    use serde_json::json;
    use std::sync::Arc;

    const P1: &str = "11111111-1111-4111-8111-111111111111";
    const U1: &str = "22222222-2222-4222-8222-222222222222";
    const U2: &str = "33333333-3333-4333-8333-333333333333";
    const L1: &str = "44444444-4444-4444-8444-444444444444";

    fn obj(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => Map::new(),
        }
    }

    fn user_props(perms: Vec<UserPermission>) -> InteractionProps {
        let mut p = InteractionProps::for_user(U1, Some(P1));
        p.user_tenant_access_permission.insert(
            P1.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: perms,
            },
        );
        p
    }

    /// A filter follows relations as far as it names them, and a match at the end says as much of
    /// a person's phone number as one on their own record.
    #[test]
    fn a_filter_reaches_no_contact_details_however_many_relations_it_follows() -> Result<(), String>
    {
        let timeline = find_table("UserOnCallLogTimeline").ok_or("UserOnCallLogTimeline")?;
        let deep = |filter: Value| {
            obj(json!({ "userNotificationRule": { "userSms": filter }, "status": "Sent" }))
        };
        for filter in [
            json!({ "phone": "+1555" }),
            json!({ "_id": U2, "phone": { "_type": "Search", "value": "+1555" } }),
            json!([{ "_id": U2 }, { "phone": "+1555" }]),
        ] {
            assert_eq!(
                check_owner_only_filter(timeline, &deep(filter.clone())),
                Err(DbError::NotAuthorized("You do not have permissions to query on phone of Phone Number for SMS Notifications through userSms on Notification Rule. This column belongs to the user it was created for, so it can only be queried by a request restricted to your own records.".to_string())),
                "{filter}"
            );
        }
        for filter in [
            json!(U2),
            json!({ "_id": U2 }),
            json!({ "isVerified": true }),
        ] {
            assert_eq!(check_owner_only_filter(timeline, &deep(filter)), Ok(()));
        }
        Ok(())
    }

    /// What reads a column holds it to its own read, however the select says it is read: the
    /// compiler takes anything but `false` and `null` for selected.
    #[tokio::test]
    async fn a_column_held_to_its_own_read_is_left_out_however_it_is_selected() -> Result<(), String>
    {
        let budget = find_table("CloudBudget").ok_or("CloudBudget")?;
        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        );
        for selected in [json!(true), json!(1), json!("true"), json!("")] {
            let select = obj(json!({ "cloudAccount": { "_id": true, "accountId": selected } }));
            let mut rows = vec![obj(
                json!({ "cloudAccount": { "_id": U2, "accountId": "123456789012" } }),
            )];
            service
                .withhold_related_columns(budget, Some(&select), &user_props(Vec::new()), &mut rows)
                .await
                .map_err(|e| e.to_string())?;
            assert_eq!(rows[0]["cloudAccount"], json!({ "_id": U2 }), "{selected}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn related_reach_filter_conditions_and_withholding_cover_single_and_multi_tenant(
    ) -> Result<(), String> {
        let cloud_account = find_table("CloudAccount").ok_or("CloudAccount")?;
        let cloud_budget = find_table("CloudBudget").ok_or("CloudBudget")?;
        let acc_col = find_column(cloud_account, "accountId").ok_or("accountId")?;

        // Root has empty reach; ungranted / blocked reader gets ScopePredicate::False.
        let reach = |props: &InteractionProps| {
            let held = RbacEngine::held_permissions_for(props, Some(P1));
            related_reach(cloud_account, acc_col, props, &held)
        };
        assert!(reach(&InteractionProps::root()).is_empty());
        let empty_user = user_props(Vec::new());
        assert_eq!(reach(&empty_user), vec![ScopePredicate::False]);
        let blocked = user_props(vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ProjectOwner"),
        ]);
        assert_eq!(reach(&blocked), vec![ScopePredicate::False]);

        // Labelled CloudAccount reader gets narrow reach & filter_conditions.
        let labelled = user_props(vec![UserPermission {
            scope: Some(PermissionScope::Labels),
            ..UserPermission::allow("ProjectMember").with_labels([L1])
        }]);
        assert!(!reach(&labelled).is_empty());
        assert!(filter_conditions(
            cloud_account,
            &obj(json!({ "accountId": "123" })),
            &InteractionProps::root()
        )
        .is_empty());
        let conds = filter_conditions(
            cloud_account,
            &obj(json!({ "_id": U1, "accountId": "123", "unknownCol": "x" })),
            &labelled,
        );
        assert!(!conds.is_empty());

        // withhold_related_columns on single-tenant and multi-tenant (with and without projectId)
        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        );
        let select = obj(json!({
            "cloudAccount": { "_id": true, "accountId": true, "regionCount": true }
        }));
        let acc_id = Uuid::new_v4().to_string();
        let mut rows = vec![obj(json!({
            "projectId": P1,
            "cloudAccount": { "_id": acc_id, "accountId": "123456789012", "regionCount": 3 }
        }))];
        // Root leaves rows untouched.
        service
            .withhold_related_columns(
                cloud_budget,
                Some(&select),
                &InteractionProps::root(),
                &mut rows,
            )
            .await
            .map_err(|e| e.to_string())?;
        assert!(rows[0]["cloudAccount"].get("accountId").is_some());

        // Single-tenant caller whose reach does not include acc_id has held columns stripped.
        service
            .withhold_related_columns(cloud_budget, Some(&select), &empty_user, &mut rows)
            .await
            .map_err(|e| e.to_string())?;
        assert!(rows[0]["cloudAccount"].get("accountId").is_none());
        assert!(rows[0]["cloudAccount"].get("regionCount").is_none());

        // Multi-tenant caller: row with projectId goes through withheld_kept_columns, row without
        // projectId goes through leave_out_every_held_column.
        let mut multi_props = empty_user.clone();
        multi_props.is_multi_tenant_request = true;
        let mut multi_rows = vec![
            obj(json!({
                "projectId": P1,
                "cloudAccount": { "_id": acc_id, "accountId": "111" }
            })),
            obj(json!({
                "cloudAccount": [{ "_id": acc_id, "accountId": "222" }]
            })),
        ];
        service
            .withhold_related_columns(cloud_budget, Some(&select), &multi_props, &mut multi_rows)
            .await
            .map_err(|e| e.to_string())?;
        assert!(multi_rows[0]["cloudAccount"].get("accountId").is_none());
        assert!(multi_rows[1]["cloudAccount"][0].get("accountId").is_none());
        Ok(())
    }
}
