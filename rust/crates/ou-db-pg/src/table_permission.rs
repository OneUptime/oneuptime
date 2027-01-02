//! What Node's database layer asks of a caller about a model's TABLE before it
//! reads or writes any of its records, the label rule it then holds each
//! record to, and the words it refuses in.
//!
//! A port of `TablePermission`'s table checks (`checkTableLevelPermissions`,
//! `checkTableLevelBlockPermissions`, `checkTableLevelReadForWrite`), of what
//! a create (`CreatePermission.checkCreatePermissions`) and a read, update or
//! delete with the caller's own props (`BasePermission.checkPermissions`) ask
//! of the table, of `CommonAPI.assertCanReadTable` and `assertCanCreateTable`,
//! of the label rule on a record of a model whose records carry labels
//! (`ReadPermission`'s grants limited to labels and blocks with labels), and
//! of `PermissionRefusalUtil`'s words, each permission named by the title
//! `PermissionHelper` gives it.
//!
//! What a caller holds is read as the generic engine reads it
//! ([`RbacEngine::held_permissions_for`], `HeldPermissionsUtil`): only an
//! allow row grants, a block with no labels takes its permission away
//! outright, and an operation on an operational resource accepts its
//! `*AllOperationalResources` wildcard unless the wildcard is blocked itself.
//!
//! The schema IR carries every model's declared `@TableAccessControl` order,
//! `PermissionHelper` display titles, and `records_in_sentence`, so every
//! [`ModelPermissions`] constant and runtime lookup is generated from the IR
//! rather than hand-written.

use crate::metadata::{
    find_column, find_table, is_excluded_for_read, OPERATIONAL_RESOURCE_WILDCARDS,
};
use crate::owned_scope::narrows_records;
use crate::props::{DatabaseRequestType, DbError, InteractionProps, UserPermission, UserType};
use crate::rbac::{column_wildcard_for, effective_column_permissions, HeldPermissions, RbacEngine};
use ou_schema_ir::{
    permission_display_title, permission_title, table_permissions as ir_table_permissions,
    PgTableDescriptor, TablePermissionsDescriptor,
};
use std::collections::HashSet;

/// A permission, and the title `PermissionHelper` gives it.
pub type TitledPermission = (&'static str, &'static str);

/// A model's permissions as the Node model declares them
/// (`@TableAccessControl`), each with its title, and what a refusal calls the
/// model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelPermissions {
    /// The model's table (`@TableMetadata`'s `tableName`).
    pub table_name: &'static str,
    /// One record, as a refusal names it (`singularName`).
    pub singular_name: &'static str,
    /// The records, as the middle of a sentence names them
    /// (`PermissionRefusalUtil.getRecordsInSentence`).
    pub records: &'static str,
    /// Whether its operations also accept the `*AllOperationalResources`
    /// wildcards (`@OperationalResource`).
    pub is_operational_resource: bool,
    /// Whether its records carry labels (an `@AccessControlColumn`), which
    /// grants and blocks limited to labels narrow.
    pub has_labels: bool,
    /// Who may create one.
    pub create: &'static [TitledPermission],
    /// Who may read one.
    pub read: &'static [TitledPermission],
    /// Who may update one.
    pub update: &'static [TitledPermission],
    /// Who may delete one.
    pub delete: &'static [TitledPermission],
}

impl ModelPermissions {
    /// Builds a compile-time `ModelPermissions` from an `ou-schema-ir` generated descriptor.
    pub const fn from_ir(ir: TablePermissionsDescriptor) -> Self {
        Self {
            table_name: ir.table_name,
            singular_name: ir.singular_name,
            records: ir.records_in_sentence,
            is_operational_resource: ir.is_operational_resource,
            has_labels: ir.has_labels,
            create: ir.create,
            read: ir.read,
            update: ir.update,
            delete: ir.delete,
        }
    }

    /// Builds `ModelPermissions` for any PostgreSQL table descriptor in `ou-schema-ir`.
    pub fn for_table(table: &PgTableDescriptor) -> Self {
        Self::from_ir(table.table_permissions())
    }

    /// The permissions any one of which allows `op`, in the model's order.
    pub const fn permissions(&self, op: DatabaseRequestType) -> &'static [TitledPermission] {
        match op {
            DatabaseRequestType::Create => self.create,
            DatabaseRequestType::Read => self.read,
            DatabaseRequestType::Update => self.update,
            DatabaseRequestType::Delete => self.delete,
        }
    }

    /// The names of [`Self::permissions`].
    pub fn names(&self, op: DatabaseRequestType) -> Vec<&'static str> {
        self.permissions(op).iter().map(|&(name, _)| name).collect()
    }

    /// The wildcard `op` accepts as well (`HeldPermissionsUtil.getModelWildcard`):
    /// its `*AllOperationalResources` permission on an operational resource,
    /// none on any other model.
    pub fn wildcard(&self, op: DatabaseRequestType) -> Option<&'static str> {
        if !self.is_operational_resource {
            return None;
        }
        OPERATIONAL_RESOURCE_WILDCARDS
            .iter()
            .find(|&&(_, kind)| kind == op)
            .map(|&(name, _)| name)
    }
}

/// The titles `PermissionHelper` gives the `*AllOperationalResources`
/// wildcards.
const WILDCARD_TITLES: [TitledPermission; 4] = [
    (
        "CreateAllOperationalResources",
        "Create All Operational Resources",
    ),
    (
        "ReadAllOperationalResources",
        "Read All Operational Resources",
    ),
    (
        "EditAllOperationalResources",
        "Edit All Operational Resources",
    ),
    (
        "DeleteAllOperationalResources",
        "Delete All Operational Resources",
    ),
];

/// What the caller holds in the project its props are for.
fn held_of(props: &InteractionProps) -> HeldPermissions {
    RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref())
}

/// What a caller missing a permission is told (Node's
/// `PermissionRefusalUtil.getMissingPermissionRefusal`): what they may not
/// do, then who can give them a permission that allows it, and which. A
/// Project Owner gives any permission, a Project Admin only those it holds,
/// so a list that holds Project Admin names both.
pub fn missing_permission_refusal(
    operation: &str,
    records: &str,
    permissions: &[TitledPermission],
    because: Option<&str>,
) -> String {
    let titles: Vec<&str> = permissions.iter().map(|&(_, title)| title).collect();
    let who = if permissions.iter().any(|&(name, _)| name == "ProjectAdmin") {
        "a Project Owner or Project Admin"
    } else {
        "a Project Owner"
    };
    let ask = match titles.as_slice() {
        [only] => format!("Ask {who} to give you this permission: {only}."),
        _ => format!(
            "Ask {who} to give you one of these permissions: {}.",
            titles.join(", ")
        ),
    };
    let because = because.map(|why| format!(": {why}")).unwrap_or_default();
    format!("You do not have permission to {operation} {records}{because}. {ask}")
}

/// The clause that names a block (Node's
/// `PermissionRefusalUtil.formatBlockRefusalClause`): the permission by its
/// title, and the teams whose block list holds it - each once, trimmed - or
/// "your team" when no row names one.
pub(crate) fn block_refusal_clause(title: &str, team_names: &[&str]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for name in team_names.iter().map(|name| name.trim()) {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    match names.as_slice() {
        [] => format!("{title} is in your team's permission block list"),
        [only] => format!("{title} is in the \"{only}\" team's permission block list"),
        many => {
            let quoted: Vec<String> = many.iter().map(|name| format!("\"{name}\"")).collect();
            format!(
                "{title} is in the {} teams' permission block list",
                quoted.join(", ")
            )
        }
    }
}

/// Grants OneUptime gives automatically that no admin can grant (`ColumnRefusalMessage.UNNAMED_GRANTS`).
const UNNAMED_GRANTS: &[&str] = &[
    "AuthenticatedRequest",
    "UnAuthorizedSsoUser",
    "ProjectApiKey",
];

/// Past participle of an operation (`PermissionRefusalUtil.getOperationPastParticiple`).
pub fn operation_past_participle(op: DatabaseRequestType) -> &'static str {
    match op {
        DatabaseRequestType::Create => "created",
        DatabaseRequestType::Read => "read",
        DatabaseRequestType::Update => "updated",
        DatabaseRequestType::Delete => "deleted",
    }
}

/// Refusal for an operation no permission allows on a table
/// (`PermissionRefusalUtil.getNobodyMayRefusal`).
pub fn nobody_may_refusal(singular_name: &str, op: DatabaseRequestType) -> String {
    let record_name = if singular_name.is_empty() {
        "These"
    } else {
        singular_name
    };
    format!(
        "{record_name} records cannot be {} through the Dashboard or the API: OneUptime keeps them itself.",
        operation_past_participle(op)
    )
}

/// Refusal when an update or delete needs read permission on a table nobody may read
/// (`PermissionRefusalUtil.getReadForWriteRefusal`).
pub fn read_for_write_nobody_may_refusal(singular_name: &str, op: DatabaseRequestType) -> String {
    let record_name = if singular_name.is_empty() {
        "These"
    } else {
        singular_name
    };
    format!(
        "{record_name} records cannot be {} by anyone, because nobody may read them.",
        operation_past_participle(op)
    )
}

/// Refusal for a table-level missing permission using `PermissionHelper` titles
/// (`TablePermission.checkTableLevelPermissions` + `PermissionRefusalUtil`).
pub fn missing_table_permission_refusal(
    table: &PgTableDescriptor,
    op: DatabaseRequestType,
    permissions: &[&'static str],
    because: Option<&str>,
) -> String {
    let titled: Vec<TitledPermission> = permissions
        .iter()
        .filter_map(|&perm| permission_title(perm).map(|title| (perm, title)))
        .collect();
    if titled.is_empty() {
        return if because.is_some() {
            read_for_write_nobody_may_refusal(table.singular_name, op)
        } else {
            nobody_may_refusal(table.singular_name, op)
        };
    }
    missing_permission_refusal(op.verb(), table.records_in_sentence, &titled, because)
}

/// Second sentence of a column refusal (`ColumnRefusalMessage.getWhoMay`).
pub fn column_who_may(operation: &str, permissions: &[&str]) -> String {
    if permissions.is_empty() {
        return match operation {
            "create" => {
                "No permission allows it: the column is set by the server, not by a request."
            }
            "update" => {
                "No permission allows it: the column is changed by the server, not by a request."
            }
            "select" => "No permission allows it: the column is not readable through the API.",
            "query" => "No permission allows it: the column cannot be filtered on through the API.",
            "sort" => {
                "No permission allows it: a list cannot be sorted by the column through the API."
            }
            _ => "No permission allows it.",
        }
        .to_string();
    }
    format!(
        "You need one of these permissions: {}.",
        titles_of(permissions)
    )
}

/// The titles of `permissions`, without those no admin can grant unless there are no others.
fn titles_of(permissions: &[&str]) -> String {
    let named: Vec<&str> = permissions
        .iter()
        .copied()
        .filter(|perm| !UNNAMED_GRANTS.contains(perm))
        .collect();
    let chosen = if named.is_empty() {
        permissions
    } else {
        named.as_slice()
    };
    let titles: Vec<&str> = chosen
        .iter()
        .map(|perm| permission_display_title(perm))
        .collect();
    titles.join(", ")
}

/// Refusal of an update of one record that the caller may change, for a column or a list of it,
/// called `title`, that they may write on other records only: they hold its `permissions` for
/// those with some labels or owners, or are blocked from one for a label this record carries.
pub(crate) fn written_on_others_refusal(
    table: &PgTableDescriptor,
    title: &str,
    permissions: &[&str],
) -> String {
    format!(
        "Your access lets you change the {title} of some {}, but not of this one. You need one of these permissions for this {}: {}.",
        table.plural_name,
        table.singular_name,
        titles_of(permissions)
    )
}

/// Refusal when a create or an update (`operation`) gives a value to a column the caller may
/// not write (`ColumnRefusalMessage.getWriteRefusal`). [`refused_column`] reads it.
pub fn column_write_refusal(
    operation: &str,
    column: &str,
    model_name: &str,
    permissions: &[&str],
) -> String {
    format!(
        "User is not allowed to {operation} on {column} column of {model_name}. {}",
        column_who_may(operation, permissions)
    )
}

/// The column a create or an update was refused for, when `error` is a
/// [`column_write_refusal`] and no other bad data (Node's `ColumnWriteRefusedException`).
pub fn refused_column(error: &DbError) -> Option<&str> {
    let DbError::BadData(refusal) = error else {
        return None;
    };
    let write = refusal.strip_prefix("User is not allowed to ")?;
    let named = ["create on ", "update on "]
        .into_iter()
        .find_map(|operation| write.strip_prefix(operation))?;
    let (column, _) = named.split_once(" column of ")?;
    Some(column)
}

/// Refusal when a select clause asks for a column the caller may not read
/// (`ColumnRefusalMessage.getSelectRefusal`).
pub fn column_select_refusal(column: &str, permissions: &[&str]) -> String {
    format!(
        "You do not have permissions to select on - {column}. {}",
        column_who_may("select", permissions)
    )
}

/// Refusal when a query filters on a column the caller may not read
/// (`ColumnRefusalMessage.getQueryRefusal`).
pub fn column_query_refusal(column: &str, permissions: &[&str]) -> String {
    format!(
        "You do not have permissions to query on - {column}. {}",
        column_who_may("query", permissions)
    )
}

/// Refusal when a sort orders by a column the caller may not read
/// (`ColumnRefusalMessage.getSortRefusal`).
pub fn column_sort_refusal(column: &str, permissions: &[&str]) -> String {
    format!(
        "You do not have permissions to sort on - {column}. {}",
        column_who_may("sort", permissions)
    )
}

/// Refusal when a select reads a related column held to its own read (`RelationReaders.ColumnReaders`)
/// that the caller may not read (`ColumnRefusalMessage.getRelationSelectRefusal`).
pub fn relation_select_refusal(
    column: &str,
    related_model_name: &str,
    relation_column: &str,
    model_name: &str,
    permissions: &[&str],
    why: Option<&str>,
) -> String {
    let reason = match why {
        Some(why) => why.to_string(),
        None => column_who_may("select", permissions),
    };
    format!(
        "You do not have permissions to read {column} of {related_model_name} through {relation_column} on {model_name}. {reason}"
    )
}

/// Refusal when a query filters on a related column through a relation that the caller may not read
/// (`ColumnRefusalMessage.getRelationQueryRefusal`).
pub fn relation_query_refusal(
    column: &str,
    related_model_name: &str,
    relation_column: &str,
    permissions: &[&str],
    why: Option<&str>,
) -> String {
    let reason = match why {
        Some(why) => why.to_string(),
        None => column_who_may("query", permissions),
    };
    format!(
        "You do not have permissions to query on - {column} of {related_model_name} through {relation_column}. {reason}"
    )
}

/// Refusal when a sort orders a list by a related column through a relation that the caller may not
/// read (`ColumnRefusalMessage.getRelationSortRefusal`).
pub fn relation_sort_refusal(
    column: &str,
    related_model_name: &str,
    relation_column: &str,
    permissions: &[&str],
    why: Option<&str>,
) -> String {
    let reason = match why {
        Some(why) => why.to_string(),
        None => column_who_may("sort", permissions),
    };
    format!(
        "You do not have permissions to sort on - {column} of {related_model_name} through {relation_column}. {reason}"
    )
}

/// Refusal when a sort through more than one relation orders a list by a column the caller reads on
/// some of the related records only (`ColumnRefusalMessage.getDeepRelationSortOutsideReachRefusal`).
pub fn deep_relation_sort_outside_reach_refusal(
    column: &str,
    related_model_name: &str,
    related_model_plural_name: &str,
    relation_path: &str,
) -> String {
    format!(
        "You do not have permissions to sort on - {column} of {related_model_name} through {relation_path}. Your access lets you read it only on some {related_model_plural_name}, and an order through more than one relation cannot be held to them."
    )
}

/// Refuses a caller with neither a session nor an API key when the
/// operation is not public (Node's `PublicPermission.checkIfUserIsLoggedIn`).
/// No model declared here lists `Public`, so every one of them is refused.
fn check_signed_in(
    model: &ModelPermissions,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<(), DbError> {
    let is_principal_without_person = matches!(props.user_type, UserType::Api | UserType::Workflow);
    if props.user_id.is_none() && !is_principal_without_person {
        return Err(DbError::NotAuthenticated(format!(
            "Authenticated user or a valid API key is needed to {} record of {}.",
            op.verb(),
            model.singular_name
        )));
    }
    Ok(())
}

/// Whether the project is on the plan `op` needs, and - but for an update,
/// whose own check sees what it writes - on the edition.
fn check_plan_and_edition(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<(), DbError> {
    let engine = RbacEngine::new();
    engine.check_billing_permissions(table, props, op, None)?;
    if op == DatabaseRequestType::Update {
        return Ok(());
    }
    engine.check_edition_permissions(table, props, op, None)
}

/// Node's `TablePermission.checkTableLevelPermissions`: the caller is
/// signed in, the project is on the plan `op` needs (and, but for an update,
/// the edition), and an allow row grants one of the model's permissions for
/// `op` - or its wildcard. Blocks are refused in a step of their own
/// ([`check_table_level_block_permissions`]). Root and master admins are
/// held to it as anybody is: the bypass is the caller's to make.
pub fn check_table_level_permissions(
    model: &ModelPermissions,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<(), DbError> {
    check_signed_in(model, props, op)?;
    find_table(model.table_name)
        .map(|table| check_plan_and_edition(table, props, op))
        .transpose()?;
    if held_of(props).is_granted_any(&model.names(op), model.wildcard(op)) {
        return Ok(());
    }
    Err(DbError::NotAuthorized(missing_permission_refusal(
        op.verb(),
        model.records,
        model.permissions(op),
        None,
    )))
}

/// Node's `TablePermission.checkTableLevelBlockPermissions`: a block with no
/// labels on one of the model's permissions for `op` takes the whole table
/// away, whatever the caller is allowed. The refusal names the first
/// permission that is blocked so, with every team that blocks it.
pub fn check_table_level_block_permissions(
    model: &ModelPermissions,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<(), DbError> {
    check_signed_in(model, props, op)?;
    let Some(clause) = held_of(props).block_clause(&model.names(op)) else {
        return Ok(());
    };
    Err(DbError::NotAuthorized(format!(
        "You are not authorized to {} {} because {clause}.",
        op.verb(),
        model.singular_name
    )))
}

/// Node's `TablePermission.checkTableLevelReadForWrite`, for an update or a
/// delete (`PermissionRefusalUtil.getReadForWriteRefusal`): a write reaches
/// only records the caller may read, so a caller whose read of the table a
/// block takes away, or who holds none of its read permissions (nor its read
/// wildcard), may change and delete none of them. Node's record access asks
/// it of a create as well (`RecordAccessBuilder.isRefusedOnEveryRecord`).
pub fn check_table_level_read_for_write(
    model: &ModelPermissions,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<(), DbError> {
    let held = held_of(props);
    let read = DatabaseRequestType::Read;
    let readers = model.names(read);
    if let Some(clause) = held.block_clause(&readers) {
        return Err(DbError::NotAuthorized(format!(
            "You are not authorized to {} {} because you may not read it: {clause}.",
            op.verb(),
            model.singular_name
        )));
    }
    if held.is_granted_any(&readers, model.wildcard(read)) {
        return Ok(());
    }
    Err(DbError::NotAuthorized(missing_permission_refusal(
        op.verb(),
        model.records,
        model.read,
        Some("changing or deleting a record needs permission to read it too"),
    )))
}

/// What an operation made with the caller's own props asks of the model's
/// table before it reads or writes a record: nothing of root or a master
/// admin; of a create, no block and then a grant
/// (`CreatePermission.checkCreatePermissions`); of a read, an update or a
/// delete, a grant, then no block, then - for a write - the read the write
/// needs (`BasePermission.checkPermissions` and `addRecordScopeToQuery`).
/// The records are weighed after it, by [`may_reach_record`].
pub fn check_model_permissions(
    model: &ModelPermissions,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    if op == DatabaseRequestType::Create {
        check_table_level_block_permissions(model, props, op)?;
        return check_table_level_permissions(model, props, op);
    }
    check_table_level_permissions(model, props, op)?;
    check_table_level_block_permissions(model, props, op)?;
    if op != DatabaseRequestType::Read {
        check_table_level_read_for_write(model, props, op)?;
    }
    Ok(())
}

/// Whether the caller may read `columns` of the model, and not only its records: a model keeps
/// some of its columns from people who read the rest (`@ColumnAccessControl`). A read through
/// `PgService` is held to that by itself; a route with a statement of its own asks here before
/// it answers with such a column. Which records the caller reaches is asked apart. No column the
/// model does not have is read, and root and a master admin read every one.
pub fn may_read_columns(
    table: &PgTableDescriptor,
    columns: &[&str],
    props: &InteractionProps,
) -> bool {
    let read = DatabaseRequestType::Read;
    if check_model_permissions(&ModelPermissions::for_table(table), props, read).is_err() {
        return false;
    }
    let held = held_of(props);
    columns.iter().all(|name| {
        find_column(table, name).is_some_and(|column| {
            props.is_root
                || props.is_master_admin
                || is_excluded_for_read(name)
                || held.reads_column(table, &effective_column_permissions(table, column, read))
        })
    })
}

/// Refuses a caller who may not write `columns` of the model, whatever else of its records they
/// may change, in the words an update that gave them a value is refused with
/// ([`refused_column`] reads them). An update through `PgService` is held to that by itself, but
/// for a column only OneUptime fills in (`server_set_columns`): a route that writes one because a
/// person asks for it asks here first. Which records the caller may change is asked apart.
pub fn check_columns_update(
    table: &PgTableDescriptor,
    columns: &[&str],
    props: &InteractionProps,
) -> Result<(), DbError> {
    let update = DatabaseRequestType::Update;
    check_model_permissions(&ModelPermissions::for_table(table), props, update)?;
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let held = held_of(props);
    for name in columns {
        let writers = find_column(table, name)
            .map(|column| effective_column_permissions(table, column, update))
            .unwrap_or_default();
        let wildcard = column_wildcard_for(table, update, &writers);
        if held.find_table_wide_block(&writers).is_some()
            || !held.is_granted_any(&writers, wildcard)
        {
            return Err(DbError::BadData(column_write_refusal(
                update.verb(),
                name,
                table.singular_name,
                &writers,
            )));
        }
    }
    Ok(())
}

/// Node's `CommonAPI.assertCanReadTable` and `assertCanCreateTable`
/// (`assertCanOperateOnTable`), for a route that acts as OneUptime once the
/// caller is let through: an allow row for one of the model's permissions
/// for `op` (its wildcard included), refused with the route's own
/// `message`, and then no block with no labels on any of them, refused with
/// the words that name the block. A master admin passes.
pub fn assert_can_operate_on_table(
    model: &ModelPermissions,
    props: &InteractionProps,
    op: DatabaseRequestType,
    message: &str,
) -> Result<(), DbError> {
    if props.is_master_admin {
        return Ok(());
    }
    if !held_of(props).is_granted_any(&model.names(op), model.wildcard(op)) {
        return Err(DbError::NotAuthorized(message.to_string()));
    }
    check_table_level_block_permissions(model, props, op)
}

/// The permissions whose blocks with labels narrow `op`'s records (Node's
/// `HeldPermissionsUtil.getLabelBlockingPermissions`): the model's own, and
/// its wildcard while the wildcard is what grants - allowed, not blocked
/// outright, and none of the model's own permissions reaching the whole
/// project.
pub fn label_blocking_permissions(
    held: &HeldPermissions,
    names: &[&'static str],
    wildcard: Option<&'static str>,
) -> Vec<&'static str> {
    let mut blocking = names.to_vec();
    if let Some(wildcard) = wildcard {
        let is_granting = held.allowed.contains(wildcard) && !held.blocked.contains(wildcard);
        let is_own_list_project_wide = names
            .iter()
            .any(|name| held.allowed_project_wide.contains(*name));
        if is_granting && !is_own_list_project_wide {
            blocking.push(wildcard);
        }
    }
    blocking
}

/// Whether a record carrying `record_labels`, in lower case, carries one of `labels`.
fn carries_any(record_labels: &HashSet<String>, labels: &[String]) -> bool {
    let mut labels = labels.iter();
    labels.any(|label| record_labels.contains(&label.trim().to_ascii_lowercase()))
}

/// Whether the Owned scope narrows `op` on the model's records (Node's
/// `OwnedScopePermission.narrowsRecords`, `narrows_records`): it has owners, or
/// takes them from a parent, and `op` is not a read the scope leaves alone.
fn owned_scope_narrows(model: &ModelPermissions, op: DatabaseRequestType) -> bool {
    find_table(model.table_name).is_some_and(|table| narrows_records(table, op))
}

/// What one operation's grants and blocks leave a record carrying
/// `labels`, in lower case, that nobody owns (Node's `LabelAccess.getReach` weighed by
/// `weighRecord`): a block with labels on a label it carries takes it away;
/// a grant reaching the whole project reaches it, as does one limited to a
/// label it carries; a grant limited to labels it carries none of, or to
/// owned records where the Owned scope narrows the model, does not.
fn reaches_record(
    model: &ModelPermissions,
    held: &HeldPermissions,
    op: DatabaseRequestType,
    labels: &HashSet<String>,
) -> bool {
    let names = model.names(op);
    let wildcard = model.wildcard(op);
    let blocking = label_blocking_permissions(held, &names, wildcard);
    let is_blocked = held.rows.iter().any(|row| {
        row.is_block_row()
            && blocking.contains(&row.permission.as_str())
            && carries_any(labels, &row.label_ids)
    });
    if is_blocked {
        return false;
    }
    let grants = held.matching_allow_rows(&names, wildcard);
    if grants.iter().any(|row| row.is_project_wide()) {
        return true;
    }
    let limited: Vec<&&UserPermission> = grants
        .iter()
        .filter(|row| row.is_limited_to_labels())
        .collect();
    if limited
        .iter()
        .any(|row| carries_any(labels, &row.label_ids))
    {
        return true;
    }
    let is_owned_beside = grants.iter().any(|row| row.is_owned_scoped());
    let narrows = owned_scope_narrows(model, op);
    if !limited.is_empty() {
        return is_owned_beside && !narrows;
    }
    !(is_owned_beside && narrows)
}

/// Whether the caller's grants for `op` reach a record of the model carrying
/// `label_ids` (the label rule a read, an update or a delete with the
/// caller's props holds every record to: Node's
/// `AccessControlPermission.checkRecordByModel`). An update or a delete
/// reaches only a record the caller may read as well. Root, a master admin
/// and a model whose records carry no labels are not narrowed.
///
/// The records weighed this way have no owners, so a grant limited to the
/// records its holder owns reaches none of them where the Owned scope
/// narrows the model.
pub fn may_reach_record(
    model: &ModelPermissions,
    props: &InteractionProps,
    op: DatabaseRequestType,
    label_ids: &[String],
) -> bool {
    if props.is_root || props.is_master_admin || !model.has_labels {
        return true;
    }
    let held = held_of(props);
    let labels = label_ids
        .iter()
        .map(|label| label.trim().to_ascii_lowercase());
    let labels = labels.collect();
    let reaches = reaches_record(model, &held, op, &labels);
    if op == DatabaseRequestType::Read {
        return reaches;
    }
    reaches && reaches_record(model, &held, DatabaseRequestType::Read, &labels)
}

/// Node's `RuleRunPermission.assertMayChangeEveryRecord`, for a run that
/// changes records across the whole project: a grant for `op` (a create or
/// an update) that reaches every record - not one limited to labels or to
/// owned records - or the model's wildcard; no block on the table; and, on a
/// model whose records carry labels, no block with labels either. Refused
/// with `message`, which names `missing` (a permission's title) when there
/// is no such grant. A master admin passes.
///
/// An update asks the same of reading the records, as a write reaches only
/// what its caller may read ([`may_reach_record`]), and what the run answers
/// tells of the records it changed.
pub fn assert_may_change_every_record(
    model: &ModelPermissions,
    props: &InteractionProps,
    op: DatabaseRequestType,
    message: &str,
    missing: Option<&str>,
) -> Result<(), DbError> {
    if props.is_master_admin {
        return Ok(());
    }
    assert_reaches_every_record(model, props, op, message, missing)?;
    if op == DatabaseRequestType::Create {
        return Ok(());
    }
    let its_own = model.read.iter().find(|(name, _)| name.starts_with("Read"));
    let missing = its_own.map(|&(_, title)| title);
    assert_reaches_every_record(model, props, DatabaseRequestType::Read, message, missing)
}

/// What [`assert_may_change_every_record`] asks of one operation.
fn assert_reaches_every_record(
    model: &ModelPermissions,
    props: &InteractionProps,
    op: DatabaseRequestType,
    message: &str,
    missing: Option<&str>,
) -> Result<(), DbError> {
    let held = held_of(props);
    let required = model.names(op);
    let wildcard = model.wildcard(op);
    let blocked_for_some_labels = |title: &str| {
        DbError::NotAuthorized(format!(
            "{message} {title} is in your team's permission block list for some labels."
        ))
    };
    let is_granted = |labelled_blocks_refuse: bool| {
        required
            .iter()
            .any(|name| held.allowed_project_wide.contains(*name))
            || wildcard.is_some_and(|wildcard| {
                held.allowed_project_wide.contains(wildcard)
                    && !held.blocked.contains(wildcard)
                    && !(labelled_blocks_refuse && held.blocked_for_some_labels.contains(wildcard))
            })
    };
    if !is_granted(model.has_labels) {
        let wildcard_title = WILDCARD_TITLES
            .iter()
            .find(|&&(name, _)| Some(name) == wildcard)
            .map(|&(_, title)| title);
        if let Some(title) = wildcard_title.filter(|_| model.has_labels && is_granted(false)) {
            check_table_level_block_permissions(model, props, op)?;
            return Err(blocked_for_some_labels(title));
        }
        return Err(DbError::NotAuthorized(match missing {
            Some(title) => {
                format!("{message} Missing permission: {title}, for all resources in the project.")
            }
            None => message.to_string(),
        }));
    }
    check_table_level_block_permissions(model, props, op)?;
    if !model.has_labels {
        return Ok(());
    }
    let blocked = model
        .permissions(op)
        .iter()
        .find(|&&(name, _)| held.blocked_for_some_labels.contains(name));
    match blocked {
        Some(&(_, title)) => Err(blocked_for_some_labels(title)),
        None => Ok(()),
    }
}

// ----------------------------------------------------------------------------
// Generated from the canonical Schema IR (`ou_schema_ir::table_permissions`):
// `@TableAccessControl` lists in Node's declared order, `PermissionHelper`
// titles, `singularName`, `isOperationalResource`, `@AccessControlColumn`, and
// `PermissionRefusalUtil.getRecordsInSentence`.
// ----------------------------------------------------------------------------

/// `Monitor` (`Models/DatabaseModels/Monitor.ts`).
pub const MONITOR: ModelPermissions = ModelPermissions::from_ir(ir_table_permissions::MONITOR);

/// `MonitorStatusTimeline` (`Models/DatabaseModels/MonitorStatusTimeline.ts`).
pub const MONITOR_STATUS_TIMELINE: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::MONITOR_STATUS_TIMELINE);

/// `MonitorProbe` (`Models/DatabaseModels/MonitorProbe.ts`).
pub const MONITOR_PROBE: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::MONITOR_PROBE);

/// `MonitorGroup` (`Models/DatabaseModels/MonitorGroup.ts`).
pub const MONITOR_GROUP: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::MONITOR_GROUP);

/// `MonitorTemplate` (`Models/DatabaseModels/MonitorTemplate.ts`).
pub const MONITOR_TEMPLATE: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::MONITOR_TEMPLATE);

/// `Incident` (`Models/DatabaseModels/Incident.ts`).
pub const INCIDENT: ModelPermissions = ModelPermissions::from_ir(ir_table_permissions::INCIDENT);

/// `Alert` (`Models/DatabaseModels/Alert.ts`).
pub const ALERT: ModelPermissions = ModelPermissions::from_ir(ir_table_permissions::ALERT);

/// `CloudConnection` (`Models/DatabaseModels/CloudConnection.ts`).
pub const CLOUD_CONNECTION: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::CLOUD_CONNECTION);

/// `CloudResource` (`Models/DatabaseModels/CloudResource.ts`).
pub const CLOUD_RESOURCE: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::CLOUD_RESOURCE);

/// `CloudCostRecommendation` (`Models/DatabaseModels/CloudCostRecommendation.ts`): a saving.
pub const CLOUD_COST_RECOMMENDATION: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::CLOUD_COST_RECOMMENDATION);

/// `CodeRepository` (`Models/DatabaseModels/CodeRepository.ts`).
pub const CODE_REPOSITORY: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::CODE_REPOSITORY);

/// `DeviceManagementConnection` (`Models/DatabaseModels/DeviceManagementConnection.ts`).
pub const DEVICE_MANAGEMENT_CONNECTION: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::DEVICE_MANAGEMENT_CONNECTION);

/// `NetworkControllerConnection` (`Models/DatabaseModels/NetworkControllerConnection.ts`).
pub const NETWORK_CONTROLLER_CONNECTION: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::NETWORK_CONTROLLER_CONNECTION);

/// `NetworkDevice` (`Models/DatabaseModels/NetworkDevice.ts`).
pub const NETWORK_DEVICE: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::NETWORK_DEVICE);

/// `NetworkDeviceDiscoveryScan` (`Models/DatabaseModels/NetworkDeviceDiscoveryScan.ts`).
pub const NETWORK_DEVICE_DISCOVERY_SCAN: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::NETWORK_DEVICE_DISCOVERY_SCAN);

/// `NetworkEndpoint` (`Models/DatabaseModels/NetworkEndpoint.ts`).
pub const NETWORK_ENDPOINT: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::NETWORK_ENDPOINT);

/// `NetworkDeviceNamingRule` (`Models/DatabaseModels/NetworkDeviceNamingRule.ts`).
pub const NETWORK_DEVICE_NAMING_RULE: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::NETWORK_DEVICE_NAMING_RULE);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::{PermissionScope, PlanType, UserTenantAccessPermission};
    use std::error::Error;

    /// Every model declared here.
    const DECLARED_MODELS: &[ModelPermissions] = &[
        MONITOR,
        MONITOR_STATUS_TIMELINE,
        MONITOR_PROBE,
        MONITOR_GROUP,
        MONITOR_TEMPLATE,
        INCIDENT,
        ALERT,
        CLOUD_CONNECTION,
        CLOUD_RESOURCE,
        CLOUD_COST_RECOMMENDATION,
        CODE_REPOSITORY,
        DEVICE_MANAGEMENT_CONNECTION,
        NETWORK_CONTROLLER_CONNECTION,
        NETWORK_DEVICE,
        NETWORK_DEVICE_DISCOVERY_SCAN,
        NETWORK_ENDPOINT,
        NETWORK_DEVICE_NAMING_RULE,
    ];

    type TestResult = Result<(), Box<dyn Error>>;

    const P1: &str = "11111111-1111-4111-8111-111111111111";
    const U1: &str = "33333333-3333-4333-8333-333333333333";
    const T1: &str = "55555555-5555-4555-8555-555555555555";
    const L1: &str = "77777777-7777-4777-8777-777777777777";
    const L2: &str = "88888888-8888-4888-8888-888888888888";

    const READ: DatabaseRequestType = DatabaseRequestType::Read;
    const CREATE: DatabaseRequestType = DatabaseRequestType::Create;
    const UPDATE: DatabaseRequestType = DatabaseRequestType::Update;
    const DELETE: DatabaseRequestType = DatabaseRequestType::Delete;

    // Node's words for the same callers, from running `TablePermission`,
    // `CreatePermission` and `PermissionRefusalUtil`.
    const READ_GROUPS_REFUSED: &str = "You do not have permission to read monitor groups. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor Group.";
    const UPDATE_MONITORS_REFUSED: &str = "You do not have permission to update monitors. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Monitor Admin, Monitor Member, Edit Monitor.";
    const READ_MONITORS_REFUSED: &str = "You do not have permission to read monitors. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor.";
    const CREATE_DEVICES_REFUSED: &str = "You do not have permission to create network devices. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Settings Admin, Settings Member, Create Network Device, Network Admin, Network Member.";
    const ANONYMOUS_REFUSED: &str =
        "Authenticated user or a valid API key is needed to read record of Monitor Group.";
    const BLOCKED_BY_OPS: &str = "You are not authorized to read Monitor because Project Member is in the \"Ops\" team's permission block list.";
    const BLOCKED_BY_YOUR_TEAM: &str = "You are not authorized to read Monitor because Project Member is in your team's permission block list.";
    const BLOCKED_BY_TWO_TEAMS: &str = "You are not authorized to read Monitor because Project Member is in the \"Ops\", \"Sec\" teams' permission block list.";
    const UPDATE_BLOCKED: &str = "You are not authorized to update Monitor because Edit Monitor is in the \"Ops\" team's permission block list.";
    const CREATE_BLOCKED: &str = "You are not authorized to create Network Device because Project Member is in the \"Ops\" team's permission block list.";
    const UPDATE_NEEDS_READ: &str = "You do not have permission to update monitors: changing or deleting a record needs permission to read it too. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor.";
    const DELETE_NEEDS_READ: &str = "You do not have permission to delete monitors: changing or deleting a record needs permission to read it too. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor.";
    const UPDATE_READ_BLOCKED: &str = "You are not authorized to update Monitor because you may not read it: Viewer is in the \"Ops\", \"Sec\" teams' permission block list.";
    const DELETE_READ_BLOCKED: &str = "You are not authorized to delete Monitor because you may not read it: Project Member is in your team's permission block list.";

    fn user(rows: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps::for_user(U1, Some(P1));
        props.user_tenant_access_permission.insert(
            P1.to_string(),
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    fn allow(permission: &str) -> UserPermission {
        UserPermission::allow(permission)
    }

    fn block(permission: &str, team: Option<&str>) -> UserPermission {
        UserPermission::block(permission).with_team(T1, team)
    }

    fn labels(ids: &[&str]) -> Vec<String> {
        ids.iter().map(ToString::to_string).collect()
    }

    /// What a Runner job ran and printed is kept from Viewers, who read the job. Asking across
    /// projects at once changes nothing about it.
    #[test]
    fn a_column_is_read_by_those_its_own_list_names() -> TestResult {
        let job = find_table("RunnerJob").ok_or("RunnerJob")?;
        let reads =
            |columns: &[&str], props: &InteractionProps| may_read_columns(job, columns, props);
        let told = ["_id", "createdAt", "status", "exitCode", "errorMessage"];

        for name in ["ProjectMember", "RunbookViewer", "ReadRunbookExecution"] {
            let reader = user(vec![allow(name)]);
            assert!(reads(&told, &reader), "{name}");
            assert!(reads(&["payload", "script", "output"], &reader), "{name}");
        }

        let viewer = user(vec![allow("Viewer")]);
        let mut across = viewer.clone();
        across.is_multi_tenant_request = true;
        for props in [&viewer, &across] {
            assert!(reads(&told, props));
            for column in ["payload", "script", "output"] {
                assert!(!reads(&[column], props), "{column}");
                assert!(!reads(&["status", column], props), "{column}");
            }
        }

        // Neither where a block takes a reader of the column away, nor without a read of jobs,
        // nor a column there is not.
        let blocked = user(vec![
            allow("Viewer"),
            allow("RunbookViewer"),
            block("ReadRunbookExecution", None),
        ]);
        assert!(!reads(&["payload"], &blocked));
        assert!(!reads(&["status"], &user(vec![allow("IncidentViewer")])));
        assert!(!reads(&["commandText"], &user(vec![allow("ProjectOwner")])));

        let mut root = InteractionProps::for_user(U1, Some(P1));
        root.is_root = true;
        assert!(reads(&["payload", "script"], &root));
        assert!(!reads(&["commandText"], &root));
        Ok(())
    }

    /// A device's serial number is written by fewer people than its record is.
    #[test]
    fn a_column_is_written_by_those_its_own_list_names() -> TestResult {
        let device = find_table("NetworkDevice").ok_or("NetworkDevice")?;
        let writes = |columns: &[&str], rows: Vec<UserPermission>| {
            check_columns_update(device, columns, &user(rows))
        };
        for name in ["ProjectOwner", "ProjectAdmin", "NetworkAdmin"] {
            writes(&["name", "serialNumber"], vec![allow(name)])?;
        }
        let editor = vec![allow("EditNetworkDevice"), allow("ReadNetworkDevice")];
        writes(&["serialNumber"], editor)?;

        for name in ["ProjectMember", "NetworkMember", "SettingsAdmin"] {
            writes(&["name", "hostname"], vec![allow(name)])?;
            let refusal = writes(&["name", "serialNumber"], vec![allow(name)]);
            let refusal = refusal.err().ok_or("a serial number is not theirs")?;
            assert_eq!(
                refusal.to_string(),
                "User is not allowed to update on serialNumber column of Network Device. You \
                 need one of these permissions: Project Owner, Project Admin, Edit Network \
                 Device, Network Admin."
            );
            assert_eq!(refused_column(&refusal), Some("serialNumber"));
        }

        // Neither who may change no device, nor where a block takes the change away, nor a
        // column there is not.
        let blocked = vec![allow("ProjectOwner"), block("EditNetworkDevice", None)];
        for rows in [vec![allow("Viewer")], blocked] {
            let refused = writes(&["name"], rows);
            assert!(matches!(refused, Err(DbError::NotAuthorized(_))));
        }
        assert!(writes(&["serial"], vec![allow("ProjectOwner")]).is_err());

        let mut root = InteractionProps::for_user(U1, Some(P1));
        root.is_root = true;
        check_columns_update(device, &["serialNumber"], &root)?;
        Ok(())
    }

    /// A write refused for a column is told from any other bad data, by the words every such
    /// refusal has: an update of a column only OneUptime writes too.
    #[test]
    fn the_column_a_write_was_refused_for_is_read_from_its_refusal() -> TestResult {
        let nobody: &[&str] = &[];
        for operation in [CREATE, UPDATE] {
            for permissions in [nobody, &["ProjectOwner", "ProjectAdmin"]] {
                let refusal =
                    column_write_refusal(operation.verb(), "title", "Incident", permissions);
                let refusal = DbError::BadData(refusal);
                assert_eq!(refused_column(&refusal), Some("title"), "{refusal}");
            }
        }

        let incident = find_table("Incident").ok_or("Incident")?;
        let number = serde_json::Map::from_iter([("incidentNumber".to_string(), 7.into())]);
        let refused = RbacEngine::new()
            .check_update_system_columns(incident, &number, &user(vec![allow("ProjectOwner")]))
            .err()
            .ok_or("refused")?;
        assert_eq!(
            refused.to_string(),
            "User is not allowed to update on incidentNumber column of Incident. No permission allows it: the column is changed by the server, not by a request."
        );
        assert_eq!(refused_column(&refused), Some("incidentNumber"));

        for other in [
            DbError::BadData("Unknown update column 'titel' on Incident.".to_string()),
            DbError::BadData("User is not allowed to do this.".to_string()),
            DbError::NotAuthorized(column_write_refusal("update", "title", "Incident", nobody)),
        ] {
            assert_eq!(refused_column(&other), None, "{other}");
        }
        Ok(())
    }

    fn refusal(result: Result<(), DbError>) -> Result<String, Box<dyn Error>> {
        let error = result.err().ok_or("allowed")?;
        assert!(matches!(error, DbError::NotAuthorized(_)), "{error:?}");
        Ok(error.to_string())
    }

    #[test]
    fn every_declared_model_holds_to_the_schema_ir() -> TestResult {
        for model in DECLARED_MODELS {
            let table = find_table(model.table_name).ok_or(model.table_name)?;
            assert_eq!(model.singular_name, table.singular_name);
            assert_eq!(model.is_operational_resource, table.is_operational_resource);
            assert_eq!(model.has_labels, table.access_control_column.is_some());
            for op in [CREATE, READ, UPDATE, DELETE] {
                assert_eq!(
                    model.names(op),
                    RbacEngine::table_permissions(table, op),
                    "{} {}",
                    model.table_name,
                    op.verb()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn an_operational_resource_also_accepts_its_wildcard() {
        assert_eq!(MONITOR.wildcard(READ), Some("ReadAllOperationalResources"));
        assert_eq!(
            MONITOR.wildcard(DELETE),
            Some("DeleteAllOperationalResources")
        );
        assert_eq!(MONITOR_GROUP.wildcard(READ), None);
        assert_eq!(MONITOR.names(CREATE).last(), Some(&"CreateProjectMonitor"));
    }

    #[test]
    fn a_refusal_names_who_can_give_which_permission() {
        let owner = [("ProjectOwner", "Project Owner")];
        let admin = [("ProjectAdmin", "Project Admin")];
        let two = [
            ("ProjectOwner", "Project Owner"),
            ("ReadProjectMonitor", "Read Monitor"),
        ];
        assert_eq!(
            missing_permission_refusal("read", "things", &owner, None),
            "You do not have permission to read things. Ask a Project Owner to give you this permission: Project Owner."
        );
        assert_eq!(
            missing_permission_refusal("update", "things", &two, None),
            "You do not have permission to update things. Ask a Project Owner to give you one of these permissions: Project Owner, Read Monitor."
        );
        assert_eq!(
            missing_permission_refusal("delete", "things", &admin, None),
            "You do not have permission to delete things. Ask a Project Owner or Project Admin to give you this permission: Project Admin."
        );
        assert_eq!(
            block_refusal_clause("Viewer", &["Ops", " ", "Sec", "Ops", "Night"]),
            "Viewer is in the \"Ops\", \"Sec\", \"Night\" teams' permission block list"
        );
    }

    #[test]
    fn the_table_is_granted_by_an_allow_row_or_the_wildcard() -> TestResult {
        let reader = user(vec![allow("ReadProjectIncident")]);
        assert_eq!(
            refusal(check_table_level_permissions(&MONITOR_GROUP, &reader, READ))?,
            READ_GROUPS_REFUSED
        );
        let viewer = user(vec![allow("Viewer")]);
        assert_eq!(
            refusal(check_table_level_permissions(&MONITOR, &viewer, UPDATE))?,
            UPDATE_MONITORS_REFUSED
        );
        assert_eq!(
            refusal(check_table_level_permissions(
                &NETWORK_DEVICE,
                &viewer,
                CREATE
            ))?,
            CREATE_DEVICES_REFUSED
        );
        check_table_level_permissions(&MONITOR, &viewer, READ)?;

        let wildcard = user(vec![allow("ReadAllOperationalResources")]);
        check_table_level_permissions(&MONITOR, &wildcard, READ)?;
        assert_eq!(
            refusal(check_table_level_permissions(
                &MONITOR_GROUP,
                &wildcard,
                READ
            ))?,
            READ_GROUPS_REFUSED
        );
        let blocked_wildcard = user(vec![
            allow("ReadAllOperationalResources"),
            block("ReadAllOperationalResources", None),
        ]);
        assert_eq!(
            refusal(check_table_level_permissions(
                &MONITOR,
                &blocked_wildcard,
                READ
            ))?,
            READ_MONITORS_REFUSED
        );

        // A key is signed in though not as a person; nobody else is.
        let mut key = InteractionProps::for_api_key(P1, T1, Some("Deploy key"));
        key.user_tenant_access_permission.insert(
            P1.to_string(),
            user(vec![allow("Viewer")]).user_tenant_access_permission[P1].clone(),
        );
        check_table_level_permissions(&MONITOR_GROUP, &key, READ)?;
        assert!(matches!(
            check_table_level_permissions(&MONITOR_GROUP, &InteractionProps::public(), READ),
            Err(DbError::NotAuthenticated(message)) if message == ANONYMOUS_REFUSED
        ));

        // The plan comes before the grant, the edition but for an update.
        let mut unpaid = user(vec![allow("ProjectOwner")]);
        unpaid.is_subscription_unpaid = true;
        unpaid.current_plan = Some(PlanType::Free);
        for op in [READ, UPDATE] {
            assert!(matches!(
                check_table_level_permissions(&MONITOR, &unpaid, op),
                Err(DbError::PaymentRequired(_))
            ));
        }
        Ok(())
    }

    #[test]
    fn a_block_without_labels_takes_the_table_away() -> TestResult {
        let by_ops = user(vec![
            allow("ProjectMember"),
            block("ProjectMember", Some("Ops")),
        ]);
        assert_eq!(
            refusal(check_table_level_block_permissions(&MONITOR, &by_ops, READ))?,
            BLOCKED_BY_OPS
        );
        let by_nobody = user(vec![
            allow("ProjectMember"),
            UserPermission::block("ProjectMember"),
        ]);
        assert_eq!(
            refusal(check_table_level_block_permissions(
                &MONITOR, &by_nobody, READ
            ))?,
            BLOCKED_BY_YOUR_TEAM
        );
        let by_two_teams = user(vec![
            allow("ProjectMember"),
            block("ReadProjectMonitor", Some("Night")),
            block("ProjectMember", Some("Ops")),
            block("ProjectMember", Some("Sec")),
        ]);
        assert_eq!(
            refusal(check_table_level_block_permissions(
                &MONITOR,
                &by_two_teams,
                READ
            ))?,
            BLOCKED_BY_TWO_TEAMS
        );
        let labelled = user(vec![
            allow("ProjectMember"),
            UserPermission::block("ProjectMember").with_labels([L1]),
        ]);
        check_table_level_block_permissions(&MONITOR, &labelled, READ)?;
        let edit = user(vec![
            allow("ProjectMember"),
            block("EditProjectMonitor", Some("  Ops  ")),
        ]);
        assert_eq!(
            refusal(check_table_level_block_permissions(&MONITOR, &edit, UPDATE))?,
            UPDATE_BLOCKED
        );
        Ok(())
    }

    #[test]
    fn an_operation_with_the_callers_props_asks_what_node_asks() -> TestResult {
        for props in [
            InteractionProps::root(),
            InteractionProps::master_admin(Some(U1)),
        ] {
            check_model_permissions(&MONITOR, &props, DELETE)?;
        }
        let viewer = user(vec![allow("Viewer")]);
        assert_eq!(
            refusal(check_model_permissions(&NETWORK_DEVICE, &viewer, CREATE))?,
            CREATE_DEVICES_REFUSED
        );
        let blocked_member = user(vec![
            allow("ProjectMember"),
            block("ProjectMember", Some("Ops")),
        ]);
        assert_eq!(
            refusal(check_model_permissions(
                &NETWORK_DEVICE,
                &blocked_member,
                CREATE
            ))?,
            CREATE_BLOCKED
        );
        check_model_permissions(&NETWORK_DEVICE, &user(vec![allow("ProjectMember")]), CREATE)?;
        assert_eq!(
            refusal(check_model_permissions(&MONITOR, &blocked_member, READ))?,
            BLOCKED_BY_OPS
        );
        check_model_permissions(&MONITOR, &viewer, READ)?;

        // A write needs the read of what it writes.
        let editor = user(vec![allow("EditProjectMonitor")]);
        assert_eq!(
            refusal(check_model_permissions(&MONITOR, &editor, UPDATE))?,
            UPDATE_NEEDS_READ
        );
        let deleter = user(vec![allow("DeleteProjectMonitor")]);
        assert_eq!(
            refusal(check_model_permissions(&MONITOR, &deleter, DELETE))?,
            DELETE_NEEDS_READ
        );
        let read_blocked = user(vec![
            allow("ProjectMember"),
            block("Viewer", Some("Ops")),
            block("Viewer", Some("Sec")),
        ]);
        assert_eq!(
            refusal(check_model_permissions(&MONITOR, &read_blocked, UPDATE))?,
            UPDATE_READ_BLOCKED
        );
        let member_blocked_for_reads = user(vec![
            allow("ProjectMember"),
            allow("DeleteProjectMonitor"),
            UserPermission::block("ProjectMember"),
        ]);
        assert_eq!(
            refusal(check_table_level_read_for_write(
                &MONITOR,
                &member_blocked_for_reads,
                DELETE
            ))?,
            DELETE_READ_BLOCKED
        );
        let with_wildcard = user(vec![
            allow("EditProjectMonitor"),
            allow("ReadAllOperationalResources"),
        ]);
        check_model_permissions(&MONITOR, &with_wildcard, UPDATE)?;
        Ok(())
    }

    #[test]
    fn a_route_acting_as_oneuptime_refuses_in_its_own_words_then_names_the_block() -> TestResult {
        let message = "You do not have permission to read this project's monitors.";
        check_can_operate(&InteractionProps::master_admin(Some(U1)), message)?;
        assert_eq!(
            refusal(check_can_operate(
                &user(vec![allow("ReadProjectIncident")]),
                message
            ))?,
            message
        );
        let blocked = user(vec![
            allow("ProjectMember"),
            block("ProjectMember", Some("Ops")),
        ]);
        assert_eq!(
            refusal(check_can_operate(&blocked, message))?,
            BLOCKED_BY_OPS
        );
        check_can_operate(&user(vec![allow("ReadAllOperationalResources")]), message)?;
        Ok(())
    }

    fn check_can_operate(props: &InteractionProps, message: &str) -> Result<(), DbError> {
        assert_can_operate_on_table(&MONITOR, props, READ, message)
    }

    #[test]
    fn a_records_labels_decide_whether_a_grant_reaches_it() {
        let l1 = labels(&[L1]);
        let l2 = labels(&[L2]);
        let none: Vec<String> = Vec::new();
        for props in [
            InteractionProps::root(),
            InteractionProps::master_admin(Some(U1)),
        ] {
            assert!(may_reach_record(&MONITOR, &props, UPDATE, &l1));
        }
        let limited = user(vec![allow("ProjectMember").with_labels([L1])]);
        assert!(may_reach_record(&MONITOR_PROBE, &limited, READ, &none));
        assert!(may_reach_record(&MONITOR, &limited, READ, &l1));
        assert!(!may_reach_record(&MONITOR, &limited, READ, &l2));
        assert!(may_reach_record(&MONITOR, &limited, UPDATE, &l1));

        let member = user(vec![allow("ProjectMember")]);
        assert!(may_reach_record(&MONITOR, &member, READ, &none));
        let blocked_on_l1 = user(vec![
            allow("ProjectMember"),
            UserPermission::block("ProjectMember").with_labels([L1]),
        ]);
        assert!(!may_reach_record(&MONITOR, &blocked_on_l1, READ, &l1));
        assert!(may_reach_record(&MONITOR, &blocked_on_l1, READ, &l2));

        // The wildcard's blocks with labels count while the wildcard grants.
        let wildcard_blocked_on_l1 = user(vec![
            allow("ReadAllOperationalResources"),
            UserPermission::block("ReadAllOperationalResources").with_labels([L1]),
        ]);
        assert!(!may_reach_record(
            &MONITOR,
            &wildcard_blocked_on_l1,
            READ,
            &l1
        ));
        assert!(may_reach_record(
            &MONITOR,
            &wildcard_blocked_on_l1,
            READ,
            &l2
        ));

        // An update reaches only what the caller may read.
        let edits_all_reads_l1 = user(vec![
            allow("EditProjectMonitor"),
            allow("ReadProjectMonitor").with_labels([L1]),
        ]);
        assert!(may_reach_record(&MONITOR, &edits_all_reads_l1, UPDATE, &l1));
        assert!(!may_reach_record(
            &MONITOR,
            &edits_all_reads_l1,
            UPDATE,
            &l2
        ));

        // Grants scoped to Owned reach no record here where the scope
        // narrows the model, and every record where it does not.
        let owned = allow("MonitorMember").with_scope(PermissionScope::Owned);
        let owned_only = user(vec![owned.clone()]);
        assert!(!may_reach_record(&MONITOR, &owned_only, UPDATE, &l1));
        assert!(may_reach_record(
            &MONITOR_TEMPLATE,
            &owned_only,
            UPDATE,
            &l1
        ));
        let labels_and_owned = user(vec![allow("MonitorMember").with_labels([L1]), owned]);
        assert!(!may_reach_record(&MONITOR, &labels_and_owned, UPDATE, &l2));
        assert!(may_reach_record(
            &MONITOR_TEMPLATE,
            &labels_and_owned,
            UPDATE,
            &l2
        ));
    }

    #[test]
    fn a_run_across_the_project_needs_a_grant_that_reaches_every_record() -> TestResult {
        let message = "You may not do this.";
        let check = |props: &InteractionProps, model: &ModelPermissions, missing: Option<&str>| {
            assert_may_change_every_record(model, props, UPDATE, message, missing)
        };
        check(&InteractionProps::master_admin(Some(U1)), &MONITOR, None)?;
        let limited = user(vec![allow("ProjectMember").with_labels([L1])]);
        assert_eq!(
            refusal(check(&limited, &NETWORK_DEVICE, Some("Edit Network Device")))?,
            "You may not do this. Missing permission: Edit Network Device, for all resources in the project."
        );
        assert_eq!(refusal(check(&limited, &NETWORK_DEVICE, None))?, message);

        let member = user(vec![allow("ProjectMember")]);
        check(&member, &NETWORK_DEVICE_NAMING_RULE, None)?;
        check(&member, &NETWORK_DEVICE, None)?;
        let blocked = user(vec![
            allow("ProjectMember"),
            block("ProjectMember", Some("Ops")),
        ]);
        assert!(refusal(check(&blocked, &NETWORK_DEVICE, None))?.contains("\"Ops\" team's"));
        let blocked_for_l1 = user(vec![
            allow("ProjectMember"),
            UserPermission::block("EditNetworkDevice").with_labels([L1]),
        ]);
        assert_eq!(
            refusal(check(&blocked_for_l1, &NETWORK_DEVICE, None))?,
            "You may not do this. Edit Network Device is in your team's permission block list for some labels."
        );

        // The wildcard grants, unless a block with labels takes it away.
        let wildcard = user(vec![
            allow("EditAllOperationalResources"),
            allow("ReadAllOperationalResources"),
        ]);
        check(&wildcard, &MONITOR, None)?;
        let wildcard_blocked_for_l1 = user(vec![
            allow("EditAllOperationalResources"),
            UserPermission::block("EditAllOperationalResources").with_labels([L1]),
        ]);
        assert_eq!(
            refusal(check(&wildcard_blocked_for_l1, &MONITOR, None))?,
            "You may not do this. Edit All Operational Resources is in your team's permission block list for some labels."
        );

        // An update reaches only what its caller may read, and so does one of every record: what it
        // answers tells of the records it changed.
        let edits = |mut rows: Vec<UserPermission>| {
            rows.push(allow("EditNetworkDevice"));
            user(rows)
        };
        let reads = || allow("ReadNetworkDevice");
        for reads_fewer in [
            Vec::new(),
            vec![reads().with_labels([L1])],
            vec![reads().with_scope(PermissionScope::Owned)],
        ] {
            assert_eq!(
                refusal(check(&edits(reads_fewer), &NETWORK_DEVICE, Some("Edit Network Device")))?,
                "You may not do this. Missing permission: Read Network Device, for all resources in the project."
            );
        }
        for reads_all_but_l1 in [
            edits(vec![
                reads(),
                UserPermission::block("ReadNetworkDevice").with_labels([L1]),
            ]),
            user(vec![
                allow("NetworkMember"),
                UserPermission::block("ReadNetworkDevice").with_labels([L1]),
            ]),
        ] {
            assert_eq!(
                refusal(check(&reads_all_but_l1, &NETWORK_DEVICE, None))?,
                "You may not do this. Read Network Device is in your team's permission block list for some labels."
            );
        }
        let reads_none = user(vec![
            allow("NetworkMember"),
            block("ReadNetworkDevice", Some("Ops")),
        ]);
        assert!(refusal(check(&reads_none, &NETWORK_DEVICE, None))?.contains("\"Ops\" team's"));
        check(&edits(vec![reads()]), &NETWORK_DEVICE, None)?;
        // A create makes records of its caller's own, and asks for no read.
        let creates = user(vec![allow("CreateNetworkDevice")]);
        assert_may_change_every_record(&NETWORK_DEVICE, &creates, CREATE, message, None)?;

        // ModelPermissions::for_table + permissions(op), past participles, nobody_may / read_for_write / column_who_may.
        let mon_tbl = crate::metadata::find_table("Monitor").ok_or("Monitor")?;
        let mp = ModelPermissions::for_table(mon_tbl);
        assert!(!mp.permissions(DatabaseRequestType::Create).is_empty());
        assert!(!mp.permissions(DatabaseRequestType::Read).is_empty());
        assert!(!mp.permissions(DatabaseRequestType::Update).is_empty());
        assert!(!mp.permissions(DatabaseRequestType::Delete).is_empty());

        for (op, expected) in [
            (DatabaseRequestType::Create, "created"),
            (DatabaseRequestType::Read, "read"),
            (DatabaseRequestType::Update, "updated"),
            (DatabaseRequestType::Delete, "deleted"),
        ] {
            assert_eq!(operation_past_participle(op), expected);
        }
        assert!(nobody_may_refusal("", DatabaseRequestType::Create).starts_with("These records"));
        assert!(nobody_may_refusal("Audit Log", DatabaseRequestType::Delete)
            .contains("cannot be deleted"));
        assert!(
            read_for_write_nobody_may_refusal("", DatabaseRequestType::Update)
                .starts_with("These records")
        );
        assert!(missing_table_permission_refusal(
            mon_tbl,
            DatabaseRequestType::Update,
            &[],
            Some("because")
        )
        .contains("because nobody may read them"));
        assert!(
            missing_table_permission_refusal(mon_tbl, DatabaseRequestType::Create, &[], None)
                .contains("OneUptime keeps them itself")
        );
        for (op, needle) in [
            ("create", "set by the server"),
            ("update", "changed by the server"),
            ("select", "not readable"),
            ("query", "cannot be filtered"),
            ("sort", "cannot be sorted"),
            ("other", "No permission allows it."),
        ] {
            assert!(column_who_may(op, &[]).contains(needle), "{op}");
        }
        Ok(())
    }
}
