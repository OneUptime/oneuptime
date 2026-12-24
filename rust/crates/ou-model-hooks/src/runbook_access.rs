//! Which runbooks a person may start a run of, or move a run of along (Node's
//! `RunbookRunAccess`). Everything that starts a runbook for a person asks here: the run routes,
//! the approval inbox, Ask AI, the approval of a fix, and the set-up of a runbook's schedule or
//! webhook.
//!
//! A role that runs runbooks runs those its own grant reaches: a read with the person's rows of
//! these roles alone, and their blocks, decides. So their labels and owned scope count, and a
//! grant that only shows runbooks widens nothing. The single permissions are about runs, which
//! carry no labels: they reach every runbook of the project or, scoped to Owned, those their team
//! owns.

use crate::cloud_cost_report::holds_any_of;
use ou_db_pg::record_privacy::{private_record_write_reason, PrivateRecordKind};
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, InteractionProps, PgService,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use serde_json::{Map, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// The roles whose grant runs the runbooks it reaches, and no others
/// (`RUNBOOK_RUN_ROLE_PERMISSIONS`).
const RUNBOOK_RUN_ROLE_PERMISSIONS: [&str; 5] = [
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
];

/// The single permissions that start a run (`RUNBOOK_RUN_GRANULAR_PERMISSIONS`).
pub const RUNBOOK_RUN_GRANULAR_PERMISSIONS: [&str; 1] = ["CreateRunbookExecution"];

/// The single permissions that move a run along (`RUNBOOK_ADVANCE_GRANULAR_PERMISSIONS`).
pub const RUNBOOK_ADVANCE_GRANULAR_PERMISSIONS: [&str; 2] =
    ["CreateRunbookExecution", "EditRunbookExecution"];

/// What somebody is told who may not start a run (`RUNBOOK_RUN_REFUSED_MESSAGE`).
pub const RUNBOOK_RUN_REFUSED_MESSAGE: &str =
    "You do not have permission to start runbook executions in this project.";

/// `props` holding only their rows of `permissions` in `project_id` - and every block row - and
/// none of their global permissions (`PropsHoldingOnly.build`): for asking which records one
/// grant reaches.
fn props_holding_only(
    props: &InteractionProps,
    project_id: &str,
    permissions: &[&str],
) -> InteractionProps {
    let access = props.tenant_access(project_id);
    let rows = access
        .map(|access| {
            access
                .permissions
                .iter()
                .filter(|row| {
                    row.is_block_permission || permissions.contains(&row.permission.as_str())
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut held = props.clone();
    held.tenant_id = Some(project_id.to_string());
    held.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project_id.to_string()],
        global_permissions: Vec::new(),
    });
    held.user_tenant_access_permission = HashMap::from([(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: access.is_some_and(|access| access.is_sso_sign_in_awaited),
        },
    )]);
    held
}

/// `props` holding, in `project_id`, the `granular` permissions they have for what they own, as
/// rows on reading runbooks: a read with them finds the runbooks whose runs those reach.
fn props_reading_their_own(
    props: &InteractionProps,
    project_id: &str,
    granular: &[&str],
) -> InteractionProps {
    let mut held = props_holding_only(props, project_id, granular);
    for access in held.user_tenant_access_permission.values_mut() {
        access.permissions.retain(UserPermission::is_owned_scoped);
        for row in &mut access.permissions {
            row.permission = "ReadRunbook".to_string();
        }
    }
    held
}

/// Whether a read as `held` finds the runbook `runbook`.
async fn finds_runbook(
    service: &PgService,
    runbook: Uuid,
    held: &InteractionProps,
) -> Result<bool, DbError> {
    let runbooks = find_table("Runbook")
        .ok_or_else(|| DbError::Database("No table is named Runbook.".to_string()))?;
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    match service
        .find_one_by_id(runbooks, runbook, Some(&select), held)
        .await
    {
        Ok(found) => Ok(found.is_some()),
        Err(DbError::NotAuthorized(_)) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether a grant of `props` that lets them run runbooks reaches the runbook `runbook` of
/// `project` (`RunbookRunAccess.reaches`): a run role's own, or one of the `granular` permissions,
/// for every runbook or for those its team owns. A master admin is not asked.
pub async fn reaches_runbook(
    service: &PgService,
    project: Uuid,
    runbook: Uuid,
    props: &InteractionProps,
    granular: &[&str],
) -> Result<bool, DbError> {
    if props.is_master_admin || props.is_root {
        return Ok(true);
    }
    let project_id = project.to_string();
    if holds_any_of(props, &project_id, &RUNBOOK_RUN_ROLE_PERMISSIONS) {
        let held = props_holding_only(props, &project_id, &RUNBOOK_RUN_ROLE_PERMISSIONS);
        if finds_runbook(service, runbook, &held).await? {
            return Ok(true);
        }
    }
    if !holds_any_of(props, &project_id, granular) {
        return Ok(false);
    }
    let reaches_every_runbook = props.tenant_access(&project_id).is_some_and(|access| {
        access.permissions.iter().any(|row| {
            granular.contains(&row.permission.as_str())
                && row.is_allow_row()
                && !row.is_owned_scoped()
        })
    });
    if reaches_every_runbook {
        return Ok(true);
    }
    let held = props_reading_their_own(props, &project_id, granular);
    finds_runbook(service, runbook, &held).await
}

/// Refuses `props` who may not start a run of the runbook `runbook` of `project`
/// (`RunbookRunAccess.assertMayStart`).
pub async fn check_may_start(
    service: &PgService,
    project: Uuid,
    runbook: Uuid,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let granular = &RUNBOOK_RUN_GRANULAR_PERMISSIONS;
    if reaches_runbook(service, project, runbook, props, granular).await? {
        return Ok(());
    }
    Err(DbError::NotAuthorized(
        RUNBOOK_RUN_REFUSED_MESSAGE.to_string(),
    ))
}

/// Refuses a run for the incident or alert `id` where it is private and neither a team that owns
/// it nor being named as its owner lets `props` start runs
/// (`RunbookPrivateRecordAccess.assertMayStartFor`).
pub async fn check_may_run_for(
    service: &PgService,
    kind: PrivateRecordKind,
    id: Uuid,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let runs = find_table("RunbookExecution")
        .ok_or_else(|| DbError::Database("No table is named RunbookExecution.".to_string()))?;
    if service
        .private_record_reached(runs, DatabaseRequestType::Create, id, kind, props)
        .await?
    {
        return Ok(());
    }
    Err(DbError::NotAuthorized(format!(
        "You do not have permission to run a runbook for this {}. {}",
        kind.noun,
        private_record_write_reason(kind.noun)
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::UserPermission;

    #[test]
    fn only_the_rows_of_the_named_permissions_and_the_blocks_are_held() {
        let project = Uuid::nil().to_string();
        let mut props = InteractionProps::for_user(Uuid::nil().to_string(), None::<String>);
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: Vec::new(),
            global_permissions: vec!["Viewer".to_string()],
        });
        props.user_tenant_access_permission.insert(
            project.clone(),
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission::allow("RunbookMember"),
                    UserPermission::allow("Viewer"),
                    UserPermission::block("ReadRunbook"),
                ],
                is_sso_sign_in_awaited: false,
            },
        );
        let held = props_holding_only(&props, &project, &RUNBOOK_RUN_ROLE_PERMISSIONS);
        assert_eq!(held.tenant_id.as_deref(), Some(project.as_str()));
        let rows: Vec<(&str, bool)> = held
            .tenant_access(&project)
            .map(|access| access.permissions.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|row| (row.permission.as_str(), row.is_block_permission))
            .collect();
        assert_eq!(rows, [("RunbookMember", false), ("ReadRunbook", true)]);
        assert!(held
            .user_global_access_permission
            .is_some_and(|global| global.global_permissions.is_empty()));
    }
}
