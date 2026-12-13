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
//! The schema IR lists a model's permissions sorted, while Node's refusals
//! name them in the order the model declares them, by titles the IR does not
//! carry. So each model a route checks is declared here as Node's own code
//! gives it ([`ModelPermissions`]), and a test holds every declaration to the
//! IR's lists.

use crate::metadata::{find_table, OwnerTableRegistry, OPERATIONAL_RESOURCE_WILDCARDS};
use crate::props::{DatabaseRequestType, DbError, InteractionProps, UserPermission, UserType};
use crate::rbac::{HeldPermissions, RbacEngine};
use ou_schema_ir::PgTableDescriptor;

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
pub fn block_refusal_clause(title: &str, team_names: &[&str]) -> String {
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
/// away, whatever the caller is allowed. The block named is the first such
/// row the caller holds, with the team that row comes from.
pub fn check_table_level_block_permissions(
    model: &ModelPermissions,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<(), DbError> {
    check_signed_in(model, props, op)?;
    let list = model.permissions(op);
    let held = held_of(props);
    let block = held
        .rows
        .iter()
        .filter(|row| row.is_block_row() && !row.has_labels())
        .find_map(|row| {
            list.iter()
                .find(|&&(name, _)| name == row.permission)
                .map(|&(_, title)| (title, row.team_name.as_deref()))
        });
    let Some((title, team_name)) = block else {
        return Ok(());
    };
    let teams: Vec<&str> = team_name.into_iter().collect();
    Err(DbError::NotAuthorized(format!(
        "You are not authorized to {} {} because {}.",
        op.verb(),
        model.singular_name,
        block_refusal_clause(title, &teams)
    )))
}

/// Node's `TablePermission.checkTableLevelReadForWrite`, for an update or a
/// delete (`PermissionRefusalUtil.getReadForWriteRefusal`): a write reaches
/// only records the caller may read, so a caller whose read of the table a
/// block takes away, or who holds none of its read permissions (nor its read
/// wildcard), may change and delete none of them.
fn check_table_level_read_for_write(
    model: &ModelPermissions,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<(), DbError> {
    let held = held_of(props);
    let blocked = model
        .read
        .iter()
        .find(|&&(name, _)| held.blocked.contains(name));
    if let Some(&(name, title)) = blocked {
        let teams: Vec<&str> = held
            .blocked_team_names
            .get(name)
            .map(|names| names.iter().map(String::as_str).collect())
            .unwrap_or_default();
        return Err(DbError::NotAuthorized(format!(
            "You are not authorized to {} {} because you may not read it: {}.",
            op.verb(),
            model.singular_name,
            block_refusal_clause(title, &teams)
        )));
    }
    let read = DatabaseRequestType::Read;
    if held.is_granted_any(&model.names(read), model.wildcard(read)) {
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
fn label_blocking_permissions(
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

/// Whether a record carrying `record_labels` carries one of `labels`.
fn carries_any(record_labels: &[String], labels: &[String]) -> bool {
    labels.iter().any(|label| {
        record_labels
            .iter()
            .any(|own| own.trim().eq_ignore_ascii_case(label.trim()))
    })
}

/// Whether the Owned scope narrows `op` on the model's records (Node's
/// `OwnedScopePermission.narrowsRecords`): it has owners, and `op` is not a
/// read of a model whose Owned grants leave reads alone.
fn owned_scope_narrows(model: &ModelPermissions, op: DatabaseRequestType) -> bool {
    OwnerTableRegistry::get(model.table_name)
        .is_some_and(|entry| !(op == DatabaseRequestType::Read && entry.owned_scope_leaves_reads))
}

/// What one operation's grants and blocks leave a record carrying
/// `label_ids` that nobody owns (Node's `LabelAccess.getReach` weighed by
/// `weighRecord`): a block with labels on a label it carries takes it away;
/// a grant reaching the whole project reaches it, as does one limited to a
/// label it carries; a grant limited to labels it carries none of, or to
/// owned records where the Owned scope narrows the model, does not.
fn reaches_record(
    model: &ModelPermissions,
    held: &HeldPermissions,
    op: DatabaseRequestType,
    label_ids: &[String],
) -> bool {
    let names = model.names(op);
    let wildcard = model.wildcard(op);
    let blocking = label_blocking_permissions(held, &names, wildcard);
    let is_blocked = held.rows.iter().any(|row| {
        row.is_block_row()
            && blocking.contains(&row.permission.as_str())
            && carries_any(label_ids, &row.label_ids)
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
        .any(|row| carries_any(label_ids, &row.label_ids))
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
    let reaches = reaches_record(model, &held, op, label_ids);
    if op == DatabaseRequestType::Read {
        return reaches;
    }
    reaches && reaches_record(model, &held, DatabaseRequestType::Read, label_ids)
}

/// Node's `RuleRunPermission.assertMayChangeEveryRecord`, for a run that
/// changes records across the whole project: a grant for `op` (a create or
/// an update) that reaches every record - not one limited to labels or to
/// owned records - or the model's wildcard; no block on the table; and, on a
/// model whose records carry labels, no block with labels either. Refused
/// with `message`, which names `missing` (a permission's title) when there
/// is no such grant. A master admin passes.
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
// The models the core routes check, as Node declares them. Generated by running
// the Node models (their `@TableAccessControl` lists in declared order, each
// permission's `PermissionHelper` title, `singularName`, `isOperationalResource`,
// the access control column, and `PermissionRefusalUtil.getRecordsInSentence`).
// ----------------------------------------------------------------------------

/// `Monitor` (`Models/DatabaseModels/Monitor.ts`).
pub const MONITOR: ModelPermissions = ModelPermissions {
    table_name: "Monitor",
    singular_name: "Monitor",
    records: "monitors",
    is_operational_resource: true,
    has_labels: true,
    create: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("CreateProjectMonitor", "Create Monitor"),
    ],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("MonitorViewer", "Monitor Viewer"),
        ("ReadProjectMonitor", "Read Monitor"),
    ],
    update: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("EditProjectMonitor", "Edit Monitor"),
    ],
    delete: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("DeleteProjectMonitor", "Delete Monitor"),
    ],
};

/// `MonitorStatusTimeline` (`Models/DatabaseModels/MonitorStatusTimeline.ts`).
pub const MONITOR_STATUS_TIMELINE: ModelPermissions = ModelPermissions {
    table_name: "MonitorStatusTimeline",
    singular_name: "Monitor Status Event",
    records: "monitor status events",
    is_operational_resource: false,
    has_labels: false,
    create: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        (
            "CreateMonitorStatusTimeline",
            "Create Monitor Status Timeline",
        ),
    ],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("MonitorViewer", "Monitor Viewer"),
        ("ReadMonitorStatusTimeline", "Read Monitor Status Timeline"),
    ],
    update: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("EditMonitorStatusTimeline", "Edit Monitor Status Timeline"),
    ],
    delete: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        (
            "DeleteMonitorStatusTimeline",
            "Delete Monitor Status Timeline",
        ),
    ],
};

/// `MonitorProbe` (`Models/DatabaseModels/MonitorProbe.ts`).
pub const MONITOR_PROBE: ModelPermissions = ModelPermissions {
    table_name: "MonitorProbe",
    singular_name: "Monitor Probe",
    records: "monitor probes",
    is_operational_resource: false,
    has_labels: false,
    create: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("CreateMonitorProbe", "Create Monitor Probe"),
    ],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("MonitorViewer", "Monitor Viewer"),
        ("ReadMonitorProbe", "Read Monitor Probe"),
    ],
    update: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("EditMonitorProbe", "Edit Monitor Probe"),
    ],
    delete: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("DeleteMonitorProbe", "Delete Monitor Probe"),
    ],
};

/// `MonitorGroup` (`Models/DatabaseModels/MonitorGroup.ts`).
pub const MONITOR_GROUP: ModelPermissions = ModelPermissions {
    table_name: "MonitorGroup",
    singular_name: "Monitor Group",
    records: "monitor groups",
    is_operational_resource: false,
    has_labels: true,
    create: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("CreateMonitorGroup", "Create Monitor Group"),
    ],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("MonitorViewer", "Monitor Viewer"),
        ("ReadMonitorGroup", "Read Monitor Group"),
    ],
    update: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("EditMonitorGroup", "Edit Monitor Group"),
    ],
    delete: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("DeleteMonitorGroup", "Delete Monitor Group"),
    ],
};

/// `MonitorTemplate` (`Models/DatabaseModels/MonitorTemplate.ts`).
pub const MONITOR_TEMPLATE: ModelPermissions = ModelPermissions {
    table_name: "MonitorTemplate",
    singular_name: "Monitor Template",
    records: "monitor templates",
    is_operational_resource: false,
    has_labels: true,
    create: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("CreateMonitorTemplate", "Create Monitor Template"),
    ],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("MonitorViewer", "Monitor Viewer"),
        ("ReadMonitorTemplate", "Read Monitor Template"),
    ],
    update: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("EditMonitorTemplate", "Edit Monitor Template"),
    ],
    delete: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("DeleteMonitorTemplate", "Delete Monitor Template"),
    ],
};

/// `Incident` (`Models/DatabaseModels/Incident.ts`).
pub const INCIDENT: ModelPermissions = ModelPermissions {
    table_name: "Incident",
    singular_name: "Incident",
    records: "incidents",
    is_operational_resource: true,
    has_labels: true,
    create: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        ("CreateProjectIncident", "Create Incident"),
    ],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        ("IncidentViewer", "Incident Viewer"),
        ("ReadProjectIncident", "Read Incident"),
    ],
    update: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        ("EditProjectIncident", "Edit Incident"),
    ],
    delete: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        ("DeleteProjectIncident", "Delete Incident"),
    ],
};

/// `Alert` (`Models/DatabaseModels/Alert.ts`).
pub const ALERT: ModelPermissions = ModelPermissions {
    table_name: "Alert",
    singular_name: "Alert",
    records: "alerts",
    is_operational_resource: true,
    has_labels: true,
    create: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("AlertAdmin", "Alert Admin"),
        ("AlertMember", "Alert Member"),
        ("CreateAlert", "Create Alert"),
    ],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("AlertAdmin", "Alert Admin"),
        ("AlertMember", "Alert Member"),
        ("AlertViewer", "Alert Viewer"),
        ("ReadAlert", "Read Alert"),
    ],
    update: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("AlertAdmin", "Alert Admin"),
        ("AlertMember", "Alert Member"),
        ("EditAlert", "Edit Alert"),
    ],
    delete: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("AlertAdmin", "Alert Admin"),
        ("AlertMember", "Alert Member"),
        ("DeleteAlert", "Delete Alert"),
    ],
};

/// `CloudConnection` (`Models/DatabaseModels/CloudConnection.ts`).
pub const CLOUD_CONNECTION: ModelPermissions = ModelPermissions {
    table_name: "CloudConnection",
    singular_name: "Cloud Connection",
    records: "cloud connections",
    is_operational_resource: false,
    has_labels: false,
    create: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("CloudAdmin", "Cloud Admin"),
    ],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("SettingsViewer", "Settings Viewer"),
        ("ReadCloudResource", "Read Cloud Resource"),
        ("CloudAdmin", "Cloud Admin"),
        ("CloudMember", "Cloud Member"),
        ("CloudViewer", "Cloud Viewer"),
    ],
    update: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("CloudAdmin", "Cloud Admin"),
    ],
    delete: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("CloudAdmin", "Cloud Admin"),
    ],
};

/// `CloudResource` (`Models/DatabaseModels/CloudResource.ts`).
pub const CLOUD_RESOURCE: ModelPermissions = ModelPermissions {
    table_name: "CloudResource",
    singular_name: "Cloud Resource",
    records: "cloud resources",
    is_operational_resource: false,
    has_labels: true,
    create: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("CreateCloudResource", "Create Cloud Resource"),
        ("CloudAdmin", "Cloud Admin"),
        ("CloudMember", "Cloud Member"),
        ("AppPlatformAdmin", "App Platform Admin"),
        ("AppPlatformMember", "App Platform Member"),
    ],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("SettingsViewer", "Settings Viewer"),
        ("ReadCloudResource", "Read Cloud Resource"),
        ("CloudAdmin", "Cloud Admin"),
        ("CloudMember", "Cloud Member"),
        ("CloudViewer", "Cloud Viewer"),
        ("AppPlatformAdmin", "App Platform Admin"),
        ("AppPlatformMember", "App Platform Member"),
        ("AppPlatformViewer", "App Platform Viewer"),
    ],
    update: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("EditCloudResource", "Edit Cloud Resource"),
        ("CloudAdmin", "Cloud Admin"),
        ("CloudMember", "Cloud Member"),
        ("AppPlatformAdmin", "App Platform Admin"),
        ("AppPlatformMember", "App Platform Member"),
    ],
    delete: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("DeleteCloudResource", "Delete Cloud Resource"),
        ("CloudAdmin", "Cloud Admin"),
        ("CloudMember", "Cloud Member"),
        ("AppPlatformAdmin", "App Platform Admin"),
        ("AppPlatformMember", "App Platform Member"),
    ],
};

/// `NetworkDevice` (`Models/DatabaseModels/NetworkDevice.ts`).
pub const NETWORK_DEVICE: ModelPermissions = ModelPermissions {
    table_name: "NetworkDevice",
    singular_name: "Network Device",
    records: "network devices",
    is_operational_resource: false,
    has_labels: true,
    create: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("CreateNetworkDevice", "Create Network Device"),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
    ],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("SettingsViewer", "Settings Viewer"),
        ("ReadNetworkDevice", "Read Network Device"),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
        ("NetworkViewer", "Network Viewer"),
    ],
    update: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("EditNetworkDevice", "Edit Network Device"),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
    ],
    delete: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("DeleteNetworkDevice", "Delete Network Device"),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
    ],
};

/// `NetworkDeviceDiscoveryScan` (`Models/DatabaseModels/NetworkDeviceDiscoveryScan.ts`).
pub const NETWORK_DEVICE_DISCOVERY_SCAN: ModelPermissions = ModelPermissions {
    table_name: "NetworkDeviceDiscoveryScan",
    singular_name: "Network Device Discovery Scan",
    records: "network device discovery scans",
    is_operational_resource: false,
    has_labels: false,
    create: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        (
            "CreateNetworkDeviceDiscoveryScan",
            "Create Network Device Discovery Scan",
        ),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
    ],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("SettingsViewer", "Settings Viewer"),
        (
            "ReadNetworkDeviceDiscoveryScan",
            "Read Network Device Discovery Scan",
        ),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
        ("NetworkViewer", "Network Viewer"),
    ],
    update: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        (
            "EditNetworkDeviceDiscoveryScan",
            "Edit Network Device Discovery Scan",
        ),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
    ],
    delete: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        (
            "DeleteNetworkDeviceDiscoveryScan",
            "Delete Network Device Discovery Scan",
        ),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
    ],
};

/// `NetworkEndpoint` (`Models/DatabaseModels/NetworkEndpoint.ts`).
pub const NETWORK_ENDPOINT: ModelPermissions = ModelPermissions {
    table_name: "NetworkEndpoint",
    singular_name: "Network Endpoint",
    records: "network endpoints",
    is_operational_resource: false,
    has_labels: false,
    create: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("CreateNetworkEndpoint", "Create Network Endpoint"),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
    ],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("SettingsViewer", "Settings Viewer"),
        ("ReadNetworkEndpoint", "Read Network Endpoint"),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
        ("NetworkViewer", "Network Viewer"),
    ],
    update: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("EditNetworkEndpoint", "Edit Network Endpoint"),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
    ],
    delete: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("DeleteNetworkEndpoint", "Delete Network Endpoint"),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
    ],
};

/// `NetworkDeviceNamingRule` (`Models/DatabaseModels/NetworkDeviceNamingRule.ts`).
pub const NETWORK_DEVICE_NAMING_RULE: ModelPermissions = ModelPermissions {
    table_name: "NetworkDeviceNamingRule",
    singular_name: "Network Device Naming Rule",
    records: "network device naming rules",
    is_operational_resource: false,
    has_labels: false,
    create: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        (
            "CreateNetworkDeviceNamingRule",
            "Create Network Device Naming Rule",
        ),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
    ],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("SettingsViewer", "Settings Viewer"),
        (
            "ReadNetworkDeviceNamingRule",
            "Read Network Device Naming Rule",
        ),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
        ("NetworkViewer", "Network Viewer"),
    ],
    update: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        (
            "EditNetworkDeviceNamingRule",
            "Edit Network Device Naming Rule",
        ),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
    ],
    delete: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        (
            "DeleteNetworkDeviceNamingRule",
            "Delete Network Device Naming Rule",
        ),
        ("NetworkAdmin", "Network Admin"),
        ("NetworkMember", "Network Member"),
    ],
};

/// Every model declared here.
pub const DECLARED_MODELS: &[ModelPermissions] = &[
    MONITOR,
    MONITOR_STATUS_TIMELINE,
    MONITOR_PROBE,
    MONITOR_GROUP,
    MONITOR_TEMPLATE,
    INCIDENT,
    ALERT,
    CLOUD_CONNECTION,
    CLOUD_RESOURCE,
    NETWORK_DEVICE,
    NETWORK_DEVICE_DISCOVERY_SCAN,
    NETWORK_ENDPOINT,
    NETWORK_DEVICE_NAMING_RULE,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::{PermissionScope, PlanType, UserTenantAccessPermission};
    use std::error::Error;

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
    const BLOCKED_BY_FIRST_ROW: &str = "You are not authorized to read Monitor because Read Monitor is in the \"Night\" team's permission block list.";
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
                let mut declared = model.names(op);
                declared.sort_unstable();
                let mut listed = RbacEngine::table_permissions(table, op).to_vec();
                listed.sort_unstable();
                assert_eq!(declared, listed, "{} {}", model.table_name, op.verb());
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
        let first_row = user(vec![
            allow("ProjectMember"),
            block("ReadProjectMonitor", Some("Night")),
            block("ProjectMember", Some("Ops")),
        ]);
        assert_eq!(
            refusal(check_table_level_block_permissions(
                &MONITOR, &first_row, READ
            ))?,
            BLOCKED_BY_FIRST_ROW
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
        let wildcard = user(vec![allow("EditAllOperationalResources")]);
        check(&wildcard, &MONITOR, None)?;
        let wildcard_blocked_for_l1 = user(vec![
            allow("EditAllOperationalResources"),
            UserPermission::block("EditAllOperationalResources").with_labels([L1]),
        ]);
        assert_eq!(
            refusal(check(&wildcard_blocked_for_l1, &MONITOR, None))?,
            "You may not do this. Edit All Operational Resources is in your team's permission block list for some labels."
        );
        Ok(())
    }
}
