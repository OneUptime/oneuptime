//! What a read shows of the records it reaches through a relation, beside the columns every
//! reader of the relation reads (Node's `OwnerOnlyColumnPermission`, `QueryPermission
//! .checkRelationQueryPermission` and `RelatedRecordReach`).
//!
//! - **A relation is followed once**: a select reads a record's own columns and those of the
//!   records it names, never of the records those name, whose own rules nothing would ask
//!   ([`check_select_depth`]).
//! - **A person's own contact details** (`is_owner_only_column`: the phone number, address or
//!   device a notification method reaches them at) are read through a relation, filtered or
//!   sorted by, only by a read whose own query is held to the caller's own rows
//!   ([`check_owner_only_columns`]): the related rows are whichever ones that query drags in, so
//!   it is the one that decides.
//! - **A column held to its own read** (`relation_readers: "column-readers"`: a data store's
//!   sensitivity and risk score, through the data assets in it) is read on the related records
//!   the caller may read it on themselves ([`related_reach`]): by their grants limited to labels
//!   or scoped to Owned and by their blocks with labels, on the related record and on the record
//!   it is read through. A list leaves it out of the others, and a filter by it - as by any column
//!   of the related record that is no label of the relation's - matches only the records the
//!   caller reads it on, since a match says what the column holds.
//!
//! OneUptime itself and a server admin read and filter by everything.

use crate::metadata::{
    current_user_column, find_column, find_relation, find_table, is_owner_only_column,
    is_parent_read_optional, operational_wildcard_for, parent_access_rule, parent_list_rule,
    target_table_of,
};
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::{extract_uuid, ScopePredicate};
use crate::rbac::{
    column_wildcard_for, effective_column_permissions, is_excluded_for_read_with_props,
    list_conditions, HeldPermissions, RbacEngine,
};
use crate::relation_id;
use crate::service::{PgRow, PgService};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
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

/// Why a person's own contact details are not read through a relation of somebody else's row
/// (`OwnerOnlyColumnPermission.checkRelationSelect`).
fn owner_only_select_refusal(
    column: &str,
    related: &PgTableDescriptor,
    relation: &str,
    table: &PgTableDescriptor,
) -> String {
    format!(
        "You do not have permissions to read {column} of {} through {relation} on {}. This column belongs to the user it was created for, so it can only be read by a query restricted to your own records.",
        related.singular_name, table.singular_name
    )
}

/// Why rows are not found by somebody's contact details through a relation
/// (`OwnerOnlyColumnPermission.checkRelationFilter`).
fn owner_only_filter_refusal(
    column: &str,
    related: &PgTableDescriptor,
    relation: &str,
    table: &PgTableDescriptor,
) -> String {
    format!(
        "You do not have permissions to query on {column} of {} through {relation} on {}. This column belongs to the user it was created for, so it can only be queried by a request restricted to your own records.",
        related.singular_name, table.singular_name
    )
}

/// Refuses a select that reads a relation of a related record: what a caller may see of it is
/// asked of nobody there (Node's `checkRelationQueryPermission`).
pub(crate) fn check_select_depth(
    table: &PgTableDescriptor,
    select: &Map<String, Value>,
) -> Result<(), DbError> {
    for (name, related_val) in select {
        let Some(target) = find_relation(table, name).and_then(target_table_of) else {
            continue;
        };
        let Some(related) = related_val.as_object() else {
            continue;
        };
        for (inner_key, column) in related {
            if column.is_object() || column.is_array() {
                return Err(DbError::BadData(
                    "You cannot query deep relations. Querying deep relations is not supported."
                        .to_string(),
                ));
            }
            let is_read = !column.is_null() && *column != Value::Bool(false);
            if is_read && find_relation(target, inner_key).is_some() {
                return Err(DbError::BadData(format!(
                    "Column {inner_key} on {} does not support read on relation query.",
                    target.singular_name
                )));
            }
        }
    }
    Ok(())
}

/// Refuses a read of `table` by `props` that shows a person's own contact details directly or
/// through a relation, or finds or sorts rows by them, unless `query` holds it to the caller's own
/// rows (Node's `OwnerOnlyColumnPermission`, `SortValidator.checkOwnerOnlySort`): a match, or a
/// place in an order, says what they are as a select does.
pub(crate) fn check_owner_only_columns(
    table: &PgTableDescriptor,
    query: &Map<String, Value>,
    select: Option<&Map<String, Value>>,
    sort: Option<&Map<String, Value>>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin || is_held_to_caller(table, query, props) {
        return Ok(());
    }
    for (name, columns) in select.into_iter().flatten() {
        let is_read = !columns.is_null() && *columns != Value::Bool(false);
        if is_read && is_owner_only_column(table.table_name, name) {
            return Err(DbError::NotAuthorized(format!(
                "You do not have permissions to read {name} on {}. This column belongs to the user it was created for, so it can only be read by a query restricted to your own records.",
                table.singular_name
            )));
        }
        let related = find_relation(table, name).and_then(target_table_of);
        let (Some(related), Some(columns)) = (related, columns.as_object()) else {
            continue;
        };
        for (column, selected) in columns {
            let is_read = !selected.is_null() && *selected != Value::Bool(false);
            if is_read && is_owner_only_column(related.table_name, column) {
                let refusal = owner_only_select_refusal(column, related, name, table);
                return Err(DbError::NotAuthorized(refusal));
            }
        }
    }
    for (name, order) in sort.into_iter().flatten() {
        if is_owner_only_column(table.table_name, name) {
            return Err(DbError::NotAuthorized(format!(
                "You do not have permissions to sort on - {name}. This column belongs to the user it was created for, so a list can be sorted by it only when the query is restricted to your own records."
            )));
        }
        check_owner_only_relation_sort(table, name, order, name)?;
    }
    check_owner_only_filter(table, query)
}

/// A sort through the relation `field` of `table`, by a column of the related record a person
/// reads only of their own records, is held as one of the listed records' own is (Node's
/// `SortValidator.checkOwnerOnlySort` with its relation path): only a read restricted to the
/// caller's own records orders by it.
fn check_owner_only_relation_sort(
    table: &PgTableDescriptor,
    field: &str,
    order: &Value,
    path: &str,
) -> Result<(), DbError> {
    let (Some(related), Some(fields)) = (
        find_relation(table, field).and_then(target_table_of),
        order.as_object(),
    ) else {
        return Ok(());
    };
    for (related_field, related_order) in fields {
        if is_owner_only_column(related.table_name, related_field) {
            return Err(DbError::NotAuthorized(format!(
                "You do not have permissions to sort on - {related_field} of {} through {path}. This column belongs to the user it was created for, so a list can be sorted by it only when the query is restricted to your own records.",
                related.singular_name
            )));
        }
        let deeper = format!("{path}.{related_field}");
        check_owner_only_relation_sort(related, related_field, related_order, &deeper)?;
    }
    Ok(())
}

/// Refuses a filter on `table` by a person's own contact details: by name, among the fields of a
/// search, in a group of filters, or through a relation, at any depth.
fn check_owner_only_filter(
    table: &PgTableDescriptor,
    filter: &Map<String, Value>,
) -> Result<(), DbError> {
    let own = |column: &str| {
        if !is_owner_only_column(table.table_name, column) {
            return Ok(());
        }
        Err(DbError::NotAuthorized(format!(
            "You do not have permissions to read {column} on {}. This column belongs to the user it was created for, so it can only be read by a query restricted to your own records.",
            table.singular_name
        )))
    };
    for (name, value) in filter {
        own(name)?;
        match value.get("_type").and_then(Value::as_str) {
            Some("MultiSearch") => {
                let fields = value.get("fields").and_then(Value::as_array);
                for field in fields.into_iter().flatten().filter_map(Value::as_str) {
                    own(field)?;
                }
            }
            Some("FilterGroups") => {
                let groups = value.get("groups").and_then(Value::as_array);
                for group in groups.into_iter().flatten().filter_map(Value::as_object) {
                    check_owner_only_filter(table, group)?;
                }
            }
            Some("LinkedTo") => {
                let relations = value.get("relations").and_then(Value::as_object);
                for rel_name in relations.into_iter().flatten().map(|(k, _)| k.as_str()) {
                    own(rel_name)?;
                }
            }
            Some(_) => {}
            None => {
                if let Some(related) = find_relation(table, name).and_then(target_table_of) {
                    check_owner_only_relation_filter((table, name), related, value)?;
                }
            }
        }
    }
    Ok(())
}

fn check_owner_only_relation_filter(
    (table, relation): (&PgTableDescriptor, &str),
    related: &PgTableDescriptor,
    value: &Value,
) -> Result<(), DbError> {
    let filters: Vec<&Map<String, Value>> = match value {
        Value::Object(filter) => vec![filter],
        Value::Array(filters) => filters.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    };
    for filter in filters {
        for (column, value) in filter {
            if is_owner_only_column(related.table_name, column) {
                let refusal = owner_only_filter_refusal(column, related, relation, table);
                return Err(DbError::NotAuthorized(refusal));
            }
            if let Some(deeper) = find_relation(related, column).and_then(target_table_of) {
                check_owner_only_relation_filter((related, column), deeper, value)?;
            }
        }
    }
    Ok(())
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

/// Where `props` read `column` of `related`'s records, by the column's own read (Node's
/// `RelatedRecordReach.getReach`): the conditions such a record meets, all of them; none when
/// they read it on every one.
pub(crate) fn related_reach(
    related: &PgTableDescriptor,
    column: &PgColumnDescriptor,
    props: &InteractionProps,
) -> Vec<ScopePredicate> {
    if props.is_root || props.is_master_admin {
        return Vec::new();
    }
    let read = DatabaseRequestType::Read;
    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    if held
        .find_table_wide_block(related.read_permissions())
        .is_some()
    {
        return vec![ScopePredicate::False];
    }
    let Some(through_parent) = parent_reach(related, props, &held) else {
        return vec![ScopePredicate::False];
    };
    // The table's read and the column's own: a record is read by both, and by neither where the
    // column's is not held.
    let mut accepted = effective_column_permissions(related, column, read);
    if accepted.is_empty() && !column.has_declared_access_control() {
        accepted = related.read_permissions().to_vec();
    }
    let wildcard = column_wildcard_for(related, read, &accepted);
    if !held.is_granted_any(&accepted, wildcard) {
        return vec![ScopePredicate::False];
    }
    let mut reach = RbacEngine::own_record_scope_predicates(related, props, read, &held);
    let by_column =
        RbacEngine::record_scope_predicates_by(related, props, read, &held, (&accepted, wildcard));
    for condition in by_column.into_iter().chain(through_parent) {
        if !reach.contains(&condition) {
            reach.push(condition);
        }
    }
    reach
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

/// What a filter through a relation to `related` adds beside the caller's own conditions there
/// (Node's `RelatedRecordReach.addToRelationFilters`): for each column it compares that is no
/// label of the relation's, the related records the caller reads it on - by their grants in
/// `project`, when the read is one of several projects.
pub(crate) fn filter_conditions(
    related: &PgTableDescriptor,
    filter: &Map<String, Value>,
    props: &InteractionProps,
    project: Option<Uuid>,
) -> Vec<ScopePredicate> {
    if props.is_root || props.is_master_admin {
        return Vec::new();
    }
    let in_project = project.map(|project| props.pinned_to_tenant(&project.to_string()));
    let props = in_project.as_ref().unwrap_or(props);
    let mut conditions: Vec<ScopePredicate> = Vec::new();
    for name in filter.keys() {
        let Some(column) = find_column(related, name) else {
            continue;
        };
        if is_excluded_for_read_with_props(column.name, props)
            || is_read_by_every_reader_of_relation(column)
        {
            continue;
        }
        for condition in related_reach(related, column, props) {
            if !conditions.contains(&condition) {
                conditions.push(condition);
            }
        }
    }
    conditions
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
    for (name, nested) in select {
        let Some((relation, nested)) = find_relation(table, name).zip(nested.as_object()) else {
            continue;
        };
        let Some(related) = target_table_of(relation) else {
            continue;
        };
        let mut kept: Vec<(Vec<ScopePredicate>, Vec<&'static str>)> = Vec::new();
        for (column, selected) in nested {
            let column = find_column(related, column)
                .filter(|column| *selected == Value::Bool(true) && is_held_to_its_own_read(column));
            let Some(column) = column else {
                continue;
            };
            let reach = related_reach(related, column, props);
            if reach.is_empty() {
                continue;
            }
            match kept.iter_mut().find(|(known, _)| *known == reach) {
                Some((_, columns)) => columns.push(column.name),
                None => kept.push((reach, vec![column.name])),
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
        for (project, rows) in by_project {
            match project {
                Some(project) => {
                    let kept = kept_columns(table, select, &props.pinned_to_tenant(&project));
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

    #[test]
    fn select_depth_and_owner_only_column_checks_refuse_leaks() -> Result<(), String> {
        let notif_rule = find_table("UserNotificationRule").ok_or("UserNotificationRule")?;
        let user_sms = find_table("UserSMS").ok_or("UserSMS")?;
        let props = user_props(vec![UserPermission::allow("ProjectOwner")]);

        // check_select_depth: shallow ok, nested object/array refused.
        check_select_depth(notif_rule, &obj(json!({ "userSms": { "_id": true } })))
            .map_err(|e| e.to_string())?;
        assert!(check_select_depth(
            notif_rule,
            &obj(json!({ "userSms": { "user": { "name": true } } }))
        )
        .is_err());
        assert!(check_select_depth(notif_rule, &obj(json!({ "userSms": { "x": [] } }))).is_err());

        // Root / master / pinned-to-caller all pass owner-only checks.
        check_owner_only_columns(
            notif_rule,
            &obj(json!({ "userId": U1 })),
            Some(&obj(json!({ "userSms": { "phone": true } }))),
            Some(&obj(json!({ "userSms": { "phone": "ASC" } }))),
            &props,
        )
        .map_err(|e| e.to_string())?;
        check_owner_only_columns(
            notif_rule,
            &Map::new(),
            Some(&obj(json!({ "userSms": { "phone": true } }))),
            None,
            &InteractionProps::root(),
        )
        .map_err(|e| e.to_string())?;

        // Unpinned select of owner-only relation column refused.
        let sel_err = check_owner_only_columns(
            notif_rule,
            &obj(json!({ "userId": U2 })),
            Some(&obj(json!({ "userSms": { "phone": true } }))),
            None,
            &props,
        );
        assert!(
            matches!(sel_err, Err(DbError::NotAuthorized(ref m)) if m.contains("read phone of Phone Number for SMS Notifications through userSms")),
            "{sel_err:?}"
        );

        // Unpinned sort on base owner-only column and relation owner-only column refused.
        let base_sort = check_owner_only_columns(
            user_sms,
            &Map::new(),
            None,
            Some(&obj(json!({ "phone": "ASC" }))),
            &props,
        );
        assert!(
            matches!(base_sort, Err(DbError::NotAuthorized(ref m)) if m.contains("sort on - phone")),
            "{base_sort:?}"
        );
        let rel_sort = check_owner_only_columns(
            notif_rule,
            &Map::new(),
            None,
            Some(&obj(json!({ "userSms": { "phone": "DESC" } }))),
            &props,
        );
        assert!(
            matches!(rel_sort, Err(DbError::NotAuthorized(ref m)) if m.contains("phone of Phone Number for SMS Notifications through userSms")),
            "{rel_sort:?}"
        );

        // Unpinned filter on direct column, MultiSearch, FilterGroups, relation object, relation array refused.
        assert!(check_owner_only_columns(
            user_sms,
            &obj(json!({ "phone": "+1555" })),
            None,
            None,
            &props
        )
        .is_err());
        assert!(check_owner_only_columns(
            user_sms,
            &obj(json!({ "_m": { "_type": "MultiSearch", "fields": ["name", "phone"] } })),
            None,
            None,
            &props
        )
        .is_err());
        assert!(check_owner_only_columns(
            user_sms,
            &obj(json!({ "_g": { "_type": "FilterGroups", "groups": [{ "phone": "+1" }] } })),
            None,
            None,
            &props
        )
        .is_err());
        let rel_flt = check_owner_only_columns(
            notif_rule,
            &obj(json!({ "userSms": { "phone": "+1" } })),
            None,
            None,
            &props,
        );
        assert!(
            matches!(rel_flt, Err(DbError::NotAuthorized(ref m)) if m.contains("query on phone of Phone Number for SMS Notifications through userSms")),
            "{rel_flt:?}"
        );
        assert!(check_owner_only_columns(
            notif_rule,
            &obj(json!({ "userSms": [{ "phone": "+1" }] })),
            None,
            None,
            &props
        )
        .is_err());
        Ok(())
    }

    #[tokio::test]
    async fn related_reach_filter_conditions_and_withholding_cover_single_and_multi_tenant(
    ) -> Result<(), String> {
        let cloud_account = find_table("CloudAccount").ok_or("CloudAccount")?;
        let cloud_budget = find_table("CloudBudget").ok_or("CloudBudget")?;
        let acc_col = find_column(cloud_account, "accountId").ok_or("accountId")?;

        // Root has empty reach; ungranted / blocked reader gets ScopePredicate::False.
        assert!(related_reach(cloud_account, acc_col, &InteractionProps::root()).is_empty());
        let empty_user = user_props(Vec::new());
        assert_eq!(
            related_reach(cloud_account, acc_col, &empty_user),
            vec![ScopePredicate::False]
        );
        let blocked = user_props(vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ProjectOwner"),
        ]);
        assert_eq!(
            related_reach(cloud_account, acc_col, &blocked),
            vec![ScopePredicate::False]
        );

        // Labelled CloudAccount reader gets narrow reach & filter_conditions.
        let labelled = user_props(vec![UserPermission {
            scope: Some(PermissionScope::Labels),
            ..UserPermission::allow("ProjectMember").with_labels([L1])
        }]);
        let reach = related_reach(cloud_account, acc_col, &labelled);
        assert!(!reach.is_empty());
        assert!(filter_conditions(
            cloud_account,
            &obj(json!({ "accountId": "123" })),
            &InteractionProps::root(),
            None
        )
        .is_empty());
        let conds = filter_conditions(
            cloud_account,
            &obj(json!({ "_id": U1, "accountId": "123", "unknownCol": "x" })),
            &labelled,
            Uuid::parse_str(P1).ok(),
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
