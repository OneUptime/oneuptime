//! What the workflows that run as a custom role run as once the role is deleted (Node's
//! `WorkflowsOfDeletedRoles`). A workflow whose role is gone runs nothing, so the delete of a role
//! that workflows run as says what they run as instead, in its `miscDataProps`: the default
//! permissions, or another custom role. One that does not say is refused, naming them.
//!
//! Deleting a role is no way around who may change a workflow:
//!
//! - whoever deletes it may edit every one of the workflows, or the delete is refused;
//! - another custom role is given only by who could choose it as a workflow's Run As
//!   ([`run_as::assert_may_give`]);
//! - each workflow is changed once the role is gone, by an update of its own that whoever deleted
//!   the role makes: its hooks ([`super::WorkflowRunAsHooks`]) make them its giver and give it new
//!   trigger keys, and the audit log names them. With the role gone nobody has to hold it: someone
//!   who may delete it and holds less than it says all the same what its workflows run as.
//!
//! OneUptime's own deletes, as when a project goes, ask nothing.

use std::collections::{BTreeSet, HashMap, HashSet};

use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CarryForward, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks,
    OnDelete, PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{id_in, table};
use crate::run_as;

/// What a delete says its role's workflows run as instead (`WORKFLOWS_RUN_AS_INSTEAD_KEY`).
const INSTEAD_KEY: &str = "workflowsRunAs";

/// The other custom role they run as (`WORKFLOWS_RUN_AS_INSTEAD_ROLE_KEY`).
const INSTEAD_ROLE_KEY: &str = "workflowsRunAsCustomRoleId";

/// `WORKFLOWS_RUN_AS_INSTEAD_ROLE_DELETED_MESSAGE`.
const ROLE_DELETED_MESSAGE: &str = "The workflows can't run as a custom role that is being deleted. Choose Default or another custom role.";

/// The most names a refusal lists.
const NAMES_LISTED: usize = 5;

/// The most rows one read takes (`LIMIT_MAX`).
const LIMIT_MAX: u32 = 10_000;

/// What the workflows of a deleted role run as instead (`WorkflowsRunAsInstead`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Instead {
    /// The default permissions.
    Default,
    /// The custom role with this id.
    Role(String),
}

impl Instead {
    /// What a delete says, or nothing when it does not say (`readInstead`); refused when it says
    /// something that is none of the choices.
    fn read(misc_data_props: &Map<String, Value>) -> Result<Option<Self>, DbError> {
        let said = match misc_data_props.get(INSTEAD_KEY) {
            None | Some(Value::Null) => Some(""),
            Some(said) => said.as_str().map(str::trim),
        };
        match said {
            Some("") => Ok(None),
            Some("Default") => Ok(Some(Self::Default)),
            Some("CustomRole") => {
                let role = misc_data_props.get(INSTEAD_ROLE_KEY).and_then(relation_id::read);
                let Some(id) = role.and_then(|id| Uuid::parse_str(id.trim()).ok()) else {
                    return Err(DbError::BadData(format!(
                        "Name the custom role the workflows run as instead in miscDataProps.{INSTEAD_ROLE_KEY}."
                    )));
                };
                Ok(Some(Self::Role(id.to_string())))
            }
            _ => Err(DbError::BadData(format!(
                "miscDataProps.{INSTEAD_KEY} says what the workflows that run as a deleted custom role run as instead: \"Default\", or \"CustomRole\" with miscDataProps.{INSTEAD_ROLE_KEY}."
            ))),
        }
    }

    /// What is written to each workflow.
    fn columns(&self) -> PgRow {
        object(match self {
            Self::Default => json!({ "runAs": "Default", "runAsCustomRoleId": null }),
            Self::Role(id) => json!({ "runAs": "CustomRole", "runAsCustomRoleId": id }),
        })
    }
}

/// What a delete changes once its roles are gone (`WorkflowsOfDeletedRolesPlan`).
struct Switch {
    workflow_ids: Vec<Uuid>,
    data: PgRow,
}

/// The hooks that hold the delete of a custom role to what its workflows run as (see the module).
#[derive(Debug)]
pub(super) struct DeletedRoleHooks;

#[async_trait]
impl ModelHooks for DeletedRoleHooks {
    /// `WorkflowsOfDeletedRoles.plan`: nothing is changed by a delete that is refused.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root {
            return Ok(OnDelete::new(delete_by));
        }
        let select = object(json!({ "_id": true, "name": true }));
        let roles = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let switch = plan(&ctx, &roles, &delete_by).await?;
        Ok(match switch {
            Some(switch) => OnDelete::with_carry_forward(delete_by, CarryForward::new(switch)),
            None => OnDelete::new(delete_by),
        })
    }

    /// `WorkflowsOfDeletedRoles.apply`: the roles are gone, so a workflow that could not be
    /// changed runs nothing until someone chooses again what it runs as, and that is logged.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(switch) = on_delete.carry_forward.take::<Switch>() else {
            return Ok(());
        };
        let workflows = table("Workflow")?;
        let props = &on_delete.delete_by.props;
        for id in switch.workflow_ids {
            let data = switch.data.clone();
            let changed = ctx
                .service
                .update_one_by_id(workflows, id, data, None, props)
                .await;
            let failure = match changed {
                Ok(1..) => continue,
                Ok(0) => "it is gone, or may no longer be edited".to_string(),
                Err(error) => error.to_string(),
            };
            tracing::error!("Could not switch workflow {id} to what it runs as once its custom role was deleted: {failure}");
        }
        Ok(())
    }
}

/// What the delete of `roles` changes, or nothing when no workflow runs as one of them.
async fn plan(
    ctx: &HookContext<'_>,
    roles: &[PgRow],
    delete_by: &DeleteBy,
) -> Result<Option<Switch>, DbError> {
    let role_ids: Vec<String> = roles.iter().filter_map(|role| id_in(role, "_id")).collect();
    if role_ids.is_empty() {
        return Ok(None);
    }
    // Every one, as OneUptime: whoever deletes the role may not see them all.
    let query = object(json!({ "runAsCustomRoleId": { "_type": "Includes", "value": role_ids } }));
    let select = object(json!({ "_id": true, "projectId": true }));
    let workflows = run_as::find_all(ctx.service, "Workflow", &query, &select).await?;
    let workflow_ids: Vec<Uuid> = workflows.iter().filter_map(row_id).collect();
    if workflow_ids.is_empty() {
        return Ok(None);
    }

    let props = &delete_by.props;
    let names = readable_names(ctx, &workflow_ids, props).await?;
    let Some(instead) = Instead::read(&delete_by.misc_data_props)? else {
        let role_names: Vec<&str> = roles
            .iter()
            .map(|role| role.get("name").and_then(Value::as_str).unwrap_or_default())
            .collect();
        let readable: Vec<&str> = workflow_ids
            .iter()
            .filter_map(|id| names.get(id).map(String::as_str))
            .collect();
        let refusal = unsaid_message(&role_names, &readable, workflow_ids.len());
        return Err(DbError::BadData(refusal));
    };

    if let Instead::Role(role_id) = &instead {
        if role_ids.iter().any(|id| id.eq_ignore_ascii_case(role_id)) {
            return Err(DbError::BadData(ROLE_DELETED_MESSAGE.to_string()));
        }
        let projects: BTreeSet<String> = workflows
            .iter()
            .filter_map(|workflow| id_in(workflow, "projectId"))
            .collect();
        for project_id in &projects {
            run_as::assert_may_give(
                ctx.service,
                Some(&json!("CustomRole")),
                Some(role_id),
                project_id,
                props,
            )
            .await?;
        }
    }

    let data = instead.columns();
    let editable = editable_workflows(ctx, &workflow_ids, &data, props).await?;
    let others: Vec<&Uuid> = workflow_ids
        .iter()
        .filter(|id| !editable.contains(*id))
        .collect();
    if !others.is_empty() {
        let name = others.iter().find_map(|id| names.get(*id));
        return Err(DbError::NotAuthorized(may_not_edit_message(
            name.map(String::as_str),
        )));
    }
    if instead == Instead::Default {
        let projects: BTreeSet<String> = workflows
            .iter()
            .filter_map(|workflow| id_in(workflow, "projectId"))
            .collect();
        for project_id in &projects {
            run_as::assert_may_give(
                ctx.service,
                Some(&json!("Default")),
                None,
                project_id,
                props,
            )
            .await?;
        }
    }
    Ok(Some(Switch { workflow_ids, data }))
}

/// The names of `workflow_ids` that `props` may read, by the workflow's id: none when they may
/// read no workflow (`readNames`).
async fn readable_names(
    ctx: &HookContext<'_>,
    workflow_ids: &[Uuid],
    props: &InteractionProps,
) -> Result<HashMap<Uuid, String>, DbError> {
    let select = object(json!({ "_id": true, "name": true }));
    let found = ctx
        .service
        .find_by(
            table("Workflow")?,
            with_ids(workflow_ids),
            Some(&select),
            None,
            0,
            LIMIT_MAX,
            props,
            false,
        )
        .await;
    let rows = match found {
        Ok(found) => found.rows,
        Err(DbError::NotAuthorized(_)) => Vec::new(),
        Err(error) => return Err(error),
    };
    let name_of = |row: &PgRow| {
        let name = row.get("name").and_then(Value::as_str)?.trim();
        Some((row_id(row)?, name.to_string())).filter(|(_, name)| !name.is_empty())
    };
    Ok(rows.iter().filter_map(name_of).collect())
}

/// Those of `workflow_ids` that `props` may write `data` to: their own permission to edit
/// workflows, with its labels and owners (`mayEdit`).
async fn editable_workflows(
    ctx: &HookContext<'_>,
    workflow_ids: &[Uuid],
    data: &PgRow,
    props: &InteractionProps,
) -> Result<HashSet<Uuid>, DbError> {
    let update = UpdateBy::new(with_ids(workflow_ids), data.clone(), props.clone());
    let select = object(json!({ "_id": true }));
    match ctx
        .service
        .find_updatable(table("Workflow")?, &update, &select)
        .await
    {
        Ok(rows) => Ok(rows.iter().filter_map(row_id).collect()),
        Err(DbError::NotAuthorized(_)) => Ok(HashSet::new()),
        Err(error) => Err(error),
    }
}

/// Why a delete that does not say what the `count` workflows run as instead is refused
/// (`getCustomRoleDeleteWorkflowsMessage`), with the names its caller may read.
fn unsaid_message(role_names: &[&str], workflow_names: &[&str], count: usize) -> String {
    let (role, deleting) = match role_names {
        [name] if !name.trim().is_empty() => (
            format!("the custom role \"{}\"", name.trim()),
            "Deleting the role",
        ),
        [] | [_] => ("this custom role".to_string(), "Deleting the role"),
        _ => (
            "the custom roles being deleted".to_string(),
            "Deleting them",
        ),
    };
    let (run, them, they_run) = if count == 1 {
        ("runs", "it", "it runs")
    } else {
        ("run", "them", "they run")
    };
    format!(
        "{} {run} as {role}. {deleting} would stop {them} until someone changes what {they_run} as, so say what {they_run} as instead: choose it as you delete the role in the Dashboard, or send miscDataProps.{INSTEAD_KEY} as \"Default\", or as \"CustomRole\" with miscDataProps.{INSTEAD_ROLE_KEY} naming another custom role you could give a team.",
        name_workflows(workflow_names, count),
    )
}

/// The `count` workflows a refusal is about, by the first of their names and how many more there
/// are: `The workflows "A", "B" and 3 more` (`nameWorkflows`).
fn name_workflows(names: &[&str], count: usize) -> String {
    let mut listed: Vec<String> = names
        .iter()
        .take(NAMES_LISTED)
        .map(|name| format!("\"{name}\""))
        .collect();
    let more = count.saturating_sub(listed.len());
    if listed.is_empty() {
        return match count {
            1 => "A workflow".to_string(),
            count => format!("{count} workflows"),
        };
    }
    if more > 0 {
        listed.push(format!("{more} more"));
    }
    let last = listed.pop().unwrap_or_default();
    let list = if listed.is_empty() {
        last
    } else {
        format!("{} and {last}", listed.join(", "))
    };
    let workflows = if count == 1 { "workflow" } else { "workflows" };
    format!("The {workflows} {list}")
}

/// Why someone who may not edit every one of the workflows may not delete their role
/// (`getCustomRoleDeleteWorkflowEditRefusedMessage`), naming `workflow`, one they may read.
fn may_not_edit_message(workflow: Option<&str>) -> String {
    match workflow {
        Some(name) => format!("You can't change what the workflow \"{name}\" runs as, so this custom role can't be deleted yet: deleting it changes what every workflow that runs as it runs as. Ask someone who can edit that workflow to choose what it runs as in its Settings, or to delete the role."),
        None => "You can't change what one of the workflows that run as this custom role runs as, so the role can't be deleted yet: deleting it changes what every workflow that runs as it runs as. Ask someone who can edit those workflows to choose what they run as in their Settings, or to delete the role.".to_string(),
    }
}

/// The id of a row read.
fn row_id(row: &PgRow) -> Option<Uuid> {
    Uuid::parse_str(&id_in(row, "_id")?).ok()
}

/// The query of the rows with these ids.
fn with_ids(ids: &[Uuid]) -> Map<String, Value> {
    object(json!({ "_id": { "_type": "Includes", "value": ids } }))
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a delete that says `props` runs its workflows as, or why it is refused.
    fn read(props: Value) -> Result<Option<Instead>, String> {
        Instead::read(&object(props)).map_err(|refusal| refusal.to_string())
    }

    #[test]
    fn a_delete_says_one_of_two_choices_or_nothing() {
        for unsaid in [
            json!({}),
            json!({ INSTEAD_KEY: null }),
            json!({ INSTEAD_KEY: "" }),
        ] {
            assert_eq!(read(unsaid), Ok(None));
        }
        assert_eq!(
            read(json!({ INSTEAD_KEY: "Default" })),
            Ok(Some(Instead::Default))
        );
        let id = "7c1f5b6d-2e3f-4a4b-9cad-1e2f3a4b5c6d";
        let wire = json!({ "_type": "ObjectID", "value": id });
        for role in [json!(id), json!(id.to_uppercase()), wire] {
            assert_eq!(
                read(json!({ INSTEAD_KEY: "CustomRole", INSTEAD_ROLE_KEY: role })),
                Ok(Some(Instead::Role(id.to_string())))
            );
        }

        for (role, what) in [(json!(null), "none"), (json!("owners"), "no id")] {
            let refusal = read(json!({ INSTEAD_KEY: "CustomRole", INSTEAD_ROLE_KEY: role }));
            assert!(
                refusal.as_ref().is_err_and(|refusal| refusal.ends_with("Name the custom role the workflows run as instead in miscDataProps.workflowsRunAsCustomRoleId.")),
                "{what}: {refusal:?}"
            );
        }
        for unknown in [
            json!("ProjectOwner"),
            json!("default"),
            json!(1),
            json!(true),
        ] {
            let refusal = read(json!({ INSTEAD_KEY: unknown }));
            assert!(
                refusal.as_ref().is_err_and(|refusal| refusal.ends_with("miscDataProps.workflowsRunAs says what the workflows that run as a deleted custom role run as instead: \"Default\", or \"CustomRole\" with miscDataProps.workflowsRunAsCustomRoleId.")),
                "{refusal:?}"
            );
        }
    }

    #[test]
    fn the_default_permissions_take_the_custom_role_off_a_workflow() {
        assert_eq!(
            Value::Object(Instead::Default.columns()),
            json!({ "runAs": "Default", "runAsCustomRoleId": null })
        );
        assert_eq!(
            Value::Object(Instead::Role("r".to_string()).columns()),
            json!({ "runAs": "CustomRole", "runAsCustomRoleId": "r" })
        );
    }

    #[test]
    fn a_refusal_names_the_roles_and_the_workflows_it_may() {
        assert_eq!(
            unsaid_message(&["Deployer"], &["Nightly Release"], 1),
            "The workflow \"Nightly Release\" runs as the custom role \"Deployer\". Deleting the role would stop it until someone changes what it runs as, so say what it runs as instead: choose it as you delete the role in the Dashboard, or send miscDataProps.workflowsRunAs as \"Default\", or as \"CustomRole\" with miscDataProps.workflowsRunAsCustomRoleId naming another custom role you could give a team."
        );
        let starts = [
            (unsaid_message(&["Deployer"], &["First", "Second"], 2), "The workflows \"First\" and \"Second\" run as the custom role \"Deployer\". Deleting the role would stop them until someone changes what they run as,"),
            (unsaid_message(&["A", "B"], &["W1", "W2", "W3", "W4", "W5", "W6"], 6), "The workflows \"W1\", \"W2\", \"W3\", \"W4\", \"W5\" and 1 more run as the custom roles being deleted. Deleting them would stop them"),
            (unsaid_message(&["Deployer"], &["First"], 3), "The workflows \"First\" and 2 more run as the custom role \"Deployer\"."),
            (unsaid_message(&[""], &[], 1), "A workflow runs as this custom role."),
            (unsaid_message(&["Deployer"], &[], 3), "3 workflows run as the custom role \"Deployer\"."),
        ];
        for (message, start) in starts {
            assert!(message.starts_with(start), "{message}");
        }
    }
}
