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
//!
//! A block wins over all of it: one on any of these permissions takes away the runbooks that carry
//! one of its labels, or every runbook when it has none, whichever permission runs them. A rule, a
//! workflow or a playbook starts runbooks with nobody there. Whoever sets one up needs no
//! permission to run them, but names none that a block takes away; one it named already stays.

use crate::cloud_cost_report::holds_any_of;
use crate::resource_defaults::project_id_of;
use crate::service_references::{find_one, lookup_props, rows_of_update};
use ou_db_pg::record_privacy::{private_record_write_reason, PrivateRecordKind};
use ou_db_pg::{
    find_table, resolve_reference_ids, CreateBy, DatabaseRequestType, DbError, HookContext,
    InteractionProps, PgRow, PgService, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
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

/// What somebody is told who has a runbook started that a block takes away from them.
pub const RUNBOOK_BLOCKED_IN_SET_UP_MESSAGE: &str = "You are blocked from running a runbook picked here, so you can't have it started either. Pick another runbook, or ask somebody who may run this one.";

/// What the blocks of a person take away of a project's runbooks.
#[derive(Debug, PartialEq, Eq)]
enum TakenAway<'a> {
    Nothing,
    /// Those that carry one of these labels.
    Labelled(Vec<&'a str>),
    Everything,
}

/// What the blocks of `props` in `project_id` take away: those on a run role, and on the
/// `granular` permissions asked about. OneUptime and a master admin are not asked.
fn taken_away<'a>(
    props: &'a InteractionProps,
    project_id: &str,
    granular: &[&str],
) -> TakenAway<'a> {
    if props.is_master_admin || props.is_root {
        return TakenAway::Nothing;
    }
    let mut labels = Vec::new();
    let access = props.tenant_access(project_id);
    for row in access.into_iter().flat_map(|access| &access.permissions) {
        let permission = row.permission.as_str();
        let runs = RUNBOOK_RUN_ROLE_PERMISSIONS.contains(&permission);
        if !row.is_block_row() || !(runs || granular.contains(&permission)) {
            continue;
        }
        if !row.has_labels() {
            return TakenAway::Everything;
        }
        labels.extend(row.label_ids.iter().map(String::as_str));
    }
    if labels.is_empty() {
        return TakenAway::Nothing;
    }
    TakenAway::Labelled(labels)
}

/// Whether a block of `props` takes one of `runbooks` of `project_id` away from them.
async fn takes_one_away(
    service: &PgService,
    project_id: &str,
    runbooks: &[Uuid],
    props: &InteractionProps,
    granular: &[&str],
) -> Result<bool, DbError> {
    if runbooks.is_empty() {
        return Ok(false);
    }
    let labels = match taken_away(props, project_id, granular) {
        TakenAway::Nothing => return Ok(false),
        TakenAway::Everything => return Ok(true),
        TakenAway::Labelled(labels) => labels,
    };
    let query = json!({
        "projectId": project_id,
        "_id": { "_type": "Includes", "value": runbooks },
        "labels": { "_type": "Includes", "value": labels },
    });
    let found = find_one(service, "Runbook", query, &["_id"], &lookup_props()).await?;
    Ok(found.is_some())
}

/// Whether a block keeps `props` from starting a run of the runbook `runbook` of `project`.
pub async fn is_blocked_from_starting(
    service: &PgService,
    project: Uuid,
    runbook: Uuid,
    props: &InteractionProps,
) -> Result<bool, DbError> {
    let granular = &RUNBOOK_RUN_GRANULAR_PERMISSIONS;
    takes_one_away(service, &project.to_string(), &[runbook], props, granular).await
}

/// Whether a block keeps `props` from starting runs of a runbook of `project_id`, of any.
pub(crate) fn has_run_blocks(props: &InteractionProps, project_id: &str) -> bool {
    taken_away(props, project_id, &RUNBOOK_RUN_GRANULAR_PERMISSIONS) != TakenAway::Nothing
}

/// Whether a block of `props` takes away a runbook of `project_id` that a write gives `labels`.
pub(crate) fn takes_labels_away(
    props: &InteractionProps,
    project_id: &str,
    labels: Option<&Value>,
) -> bool {
    match taken_away(props, project_id, &RUNBOOK_RUN_GRANULAR_PERMISSIONS) {
        TakenAway::Nothing => false,
        TakenAway::Everything => true,
        TakenAway::Labelled(blocked) => {
            let given = labels.map(resolve_reference_ids).unwrap_or_default();
            given.iter().any(|label| {
                let label = label.trim();
                blocked.iter().any(|id| id.eq_ignore_ascii_case(label))
            })
        }
    }
}

/// Refuses `props` who have one of `runbooks` of `project_id` started with nobody there, by a
/// rule, a workflow or a playbook, while a block takes it away from them.
pub(crate) async fn check_may_have_started(
    service: &PgService,
    project_id: &str,
    runbooks: &[Uuid],
    props: &InteractionProps,
) -> Result<(), DbError> {
    let granular = &RUNBOOK_RUN_GRANULAR_PERMISSIONS;
    if !takes_one_away(service, project_id, runbooks, props, granular).await? {
        return Ok(());
    }
    Err(DbError::NotAuthorized(
        RUNBOOK_BLOCKED_IN_SET_UP_MESSAGE.to_string(),
    ))
}

/// The runbooks a rule names.
fn runbooks_of_rule(rule: &PgRow) -> Vec<Uuid> {
    let named = rule.get("runbooks").map(resolve_reference_ids);
    let ids = named.iter().flatten();
    ids.filter_map(|id| Uuid::parse_str(id.trim()).ok())
        .collect()
}

/// A new rule names no runbook that a block takes away from whoever makes it.
pub(crate) async fn check_runbooks_of_new_rule(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
) -> Result<(), DbError> {
    let Some(project) = project_id_of(&create_by.data, &create_by.props) else {
        return Ok(());
    };
    let runbooks = runbooks_of_rule(&create_by.data);
    check_may_have_started(ctx.service, &project, &runbooks, &create_by.props).await
}

/// A change gives a rule no runbook that a block takes away from whoever makes it. Those the rule
/// names already stay: its form sends them again.
pub(crate) async fn check_runbooks_of_changed_rules(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let named = runbooks_of_rule(&update_by.data);
    let mut projects = update_by.props.user_tenant_access_permission.keys();
    let is_blocked = projects.any(|project| has_run_blocks(&update_by.props, project));
    if named.is_empty() || !is_blocked {
        return Ok(());
    }
    for rule in rows_of_update(ctx, update_by, &[], &["runbooks"]).await? {
        let Some(project) = project_id_of(&rule, &update_by.props) else {
            continue;
        };
        let held = runbooks_of_rule(&rule);
        let added = named.iter().filter(|id| !held.contains(id));
        let added: Vec<Uuid> = added.copied().collect();
        check_may_have_started(ctx.service, &project, &added, &update_by.props).await?;
    }
    Ok(())
}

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
/// for every runbook or for those its team owns, and no block on any of them takes it away. A
/// master admin is not asked.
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
    if takes_one_away(service, &project_id, &[runbook], props, granular).await? {
        return Ok(false);
    }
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
