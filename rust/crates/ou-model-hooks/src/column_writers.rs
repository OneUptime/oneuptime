//! Who may write or read one column of a table, as the column check weighs it, for the hooks that
//! hold a create to a column's update list (Node's `HeldPermissionsUtil.holdsColumnPermission`
//! and `ColumnRefusalMessage.getWriteRefusal`).
//!
//! A column's create list is often its table's, so that whoever may create a record may send the
//! column empty. Some values decide what runs on a project's Runners or who reads a secret, and
//! Node let only the column's update list write those, on a create as on an update.

use crate::cloud_cost_report::holds_any_of;
use ou_db_pg::table_permission::column_who_may;
use ou_db_pg::{
    effective_column_permissions, find_column, find_table, operational_wildcard_for,
    DatabaseRequestType, InteractionProps, RbacEngine,
};

/// The permissions `column` of `table` takes for `op`, from the schema: empty when either is
/// unknown.
pub fn column_permissions(table: &str, column: &str, op: DatabaseRequestType) -> Vec<&'static str> {
    find_table(table)
        .and_then(|descriptor| {
            find_column(descriptor, column)
                .map(|col| effective_column_permissions(descriptor, col, op))
        })
        .unwrap_or_default()
}

/// Whether the caller holds `column` of `table` for `op` in `project_id`: one of the column's
/// permissions with no block on it, or the operational-resource wildcard when the column takes
/// its table's list (`HeldPermissionsUtil.holdsColumnPermission`). OneUptime and a master admin
/// always do.
pub fn holds_column_permission(
    props: &InteractionProps,
    project_id: Option<&str>,
    table: &str,
    column: &str,
    op: DatabaseRequestType,
) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let Some(project_id) = project_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return false;
    };
    let Some(descriptor) = find_table(table) else {
        return false;
    };
    let mut accepted = column_permissions(table, column, op);
    let table_permissions = RbacEngine::table_permissions(descriptor, op);
    if !table_permissions.is_empty()
        && table_permissions
            .iter()
            .all(|permission| accepted.contains(permission))
    {
        if let Some(wildcard) = operational_wildcard_for(descriptor, op) {
            accepted.push(wildcard);
        }
    }
    !accepted.is_empty() && holds_any_of(props, project_id, &accepted)
}

/// The titles of `permissions`, as a refusal lists them (`PermissionHelper.getPermissionTitles`).
pub fn permission_titles(permissions: &[&str]) -> String {
    permissions
        .iter()
        .map(|permission| ou_schema_ir::permission_display_title(permission))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A write of `column` the caller may not make (`ColumnRefusalMessage.getWriteRefusal`):
/// `"User is not allowed to create on key column of Runner. You need one of these permissions: …"`.
pub fn column_write_refusal(
    op: DatabaseRequestType,
    table: &str,
    column: &str,
    permissions: &[&str],
) -> String {
    let (verb, operation) = match op {
        DatabaseRequestType::Update => ("update", "update"),
        _ => ("create", "create"),
    };
    let model = find_table(table).map_or(table, |descriptor| descriptor.singular_name);
    format!(
        "User is not allowed to {verb} on {column} column of {model}. {}",
        column_who_may(operation, permissions)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{UserPermission, UserTenantAccessPermission};

    const PROJECT: &str = "7f1f5a1e-2c3b-4d5e-8f90-a1b2c3d4e5f6";

    fn holding(permissions: &[&str]) -> InteractionProps {
        let mut props = InteractionProps {
            tenant_id: Some(PROJECT.to_string()),
            ..InteractionProps::default()
        };
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: permissions
                    .iter()
                    .map(|permission| UserPermission::allow(*permission))
                    .collect(),
                ..UserTenantAccessPermission::default()
            },
        );
        props
    }

    #[test]
    fn a_column_is_held_by_its_own_list_not_its_tables() {
        let writers = column_permissions("Runbook", "steps", DatabaseRequestType::Update);
        assert!(writers.contains(&"EditRunbook"), "{writers:?}");
        assert!(!writers.contains(&"ProjectMember"), "{writers:?}");
        for (held, holds) in [
            (&["EditRunbook"][..], true),
            (&["RunbookAdmin"][..], true),
            (&["ProjectMember"][..], false),
            (&["CreateRunbook"][..], false),
        ] {
            assert_eq!(
                holds_column_permission(
                    &holding(held),
                    Some(PROJECT),
                    "Runbook",
                    "steps",
                    DatabaseRequestType::Update
                ),
                holds,
                "{held:?}"
            );
        }
        // Another project's grant is no grant here.
        assert!(!holds_column_permission(
            &holding(&["ProjectOwner"]),
            Some("00000000-0000-0000-0000-000000000001"),
            "Runbook",
            "steps",
            DatabaseRequestType::Update
        ));
        let root = InteractionProps {
            is_root: true,
            ..InteractionProps::default()
        };
        assert!(holds_column_permission(
            &root,
            None,
            "Runner",
            "key",
            DatabaseRequestType::Read
        ));
    }

    #[test]
    fn a_refused_write_names_the_column_and_who_may() {
        let readers = column_permissions("Runner", "key", DatabaseRequestType::Read);
        assert_eq!(
            column_write_refusal(DatabaseRequestType::Create, "Runner", "key", &readers),
            "User is not allowed to create on key column of Runner. You need one of these permissions: Project Owner, Project Admin, Runbook Admin."
        );
    }
}
