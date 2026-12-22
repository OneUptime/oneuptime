//! What deleting a resource, or a Kubernetes cluster, leaves of its AI agent (Node's
//! `ResourceAiDeleteCleanup` and `KubernetesClusterService.settleRoundOfDeletedCluster`): the AI
//! fixes in flight on it are dismissed, each saying it was deleted and whether anything had run
//! on it, and a resource's AI agent goes with it - its row has no foreign key to the resource,
//! as a cluster's agent has. Nothing here fails or holds up the delete.

use super::AiResourceType;
use crate::js;
use chrono::Utc;
use ou_db_pg::{
    find_table, relation_id, DbError, DeleteBy, HookContext, InteractionProps, PgRow, PgService,
};
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The states a fix is in while it may still run (`AutoRemediationSuggestionStatus`).
const IN_FLIGHT: [&str; 2] = ["Planning", "Suggested"];

/// What is deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deleted {
    /// Resources of this kind.
    Resources(AiResourceType),
    /// Cloud accounts, each of one of three kinds.
    CloudAccounts,
    /// Kubernetes clusters.
    KubernetesClusters,
}

impl Deleted {
    /// The column a fix names what it is for by.
    const fn fix_column(self) -> &'static str {
        match self {
            Self::Resources(_) | Self::CloudAccounts => "resourceId",
            Self::KubernetesClusters => "kubernetesClusterId",
        }
    }

    /// The kinds of resource they may be; none for a cluster, which has a column of its own.
    fn kinds(self) -> Vec<&'static str> {
        match self {
            Self::Resources(kind) => vec![kind.name()],
            Self::CloudAccounts => AiResourceType::CLOUDS.map(AiResourceType::name).to_vec(),
            Self::KubernetesClusters => Vec::new(),
        }
    }

    /// The rows of a table that are about one of `ids`.
    fn rows_about(self, ids: &[String]) -> Map<String, Value> {
        let mut query = Map::new();
        query.insert(
            self.fix_column().to_string(),
            json!({ "_type": "Includes", "value": ids }),
        );
        let kinds = self.kinds();
        if !kinds.is_empty() {
            query.insert(
                "resourceType".to_string(),
                json!({ "_type": "Includes", "value": kinds }),
            );
        }
        query
    }
}

/// What a delete of resources takes with it, read before it.
#[derive(Debug, Clone)]
pub struct DeletedResources {
    deleted: Deleted,
    /// Each resource's name, by its id in lowercase.
    names: BTreeMap<String, String>,
    /// The fixes in flight on them.
    fixes: Vec<PgRow>,
}

fn table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

fn select(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

/// Reads the resources a delete takes, the delete held to them, and the fixes in flight on
/// them. Fixes that cannot be read are left: they fail at their next command, as the resource
/// is gone.
pub async fn before_delete(
    ctx: HookContext<'_>,
    deleted: Deleted,
    delete_by: &mut DeleteBy,
) -> Result<DeletedResources, DbError> {
    let rows = ctx
        .service
        .find_rows_and_hold_delete_to_them(ctx.table, delete_by, &select(&["_id", "name"]))
        .await?;
    let names: BTreeMap<String, String> = rows
        .iter()
        .filter_map(|row| {
            let id = row.get("_id").and_then(relation_id::read)?;
            let name = row.get("name").and_then(Value::as_str).unwrap_or_default();
            Some((id.to_ascii_lowercase(), js::trim(name).to_string()))
        })
        .collect();
    let ids: Vec<String> = names.keys().cloned().collect();
    let fixes = if ids.is_empty() {
        Vec::new()
    } else {
        match read_fixes(ctx.service, deleted, &ids).await {
            Ok(fixes) => fixes,
            Err(error) => {
                tracing::error!(
                    "Could not read the AI fixes in flight on the {} rows being deleted: {error}",
                    ctx.table.table_name
                );
                Vec::new()
            }
        }
    };
    Ok(DeletedResources {
        deleted,
        names,
        fixes,
    })
}

async fn read_fixes(
    service: &PgService,
    deleted: Deleted,
    ids: &[String],
) -> Result<Vec<PgRow>, DbError> {
    let mut query = deleted.rows_about(ids);
    query.insert(
        "status".to_string(),
        json!({ "_type": "Includes", "value": IN_FLIGHT }),
    );
    let found = service
        .find_by(
            table("AutoRemediationSuggestion")?,
            query,
            Some(&select(&[
                "_id",
                "status",
                "resourceType",
                "resourceId",
                "kubernetesClusterId",
                "rationaleMarkdown",
                "commandPlan",
            ])),
            None,
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows)
}

/// Dismisses the fixes in flight on what was deleted, then deletes the resources' AI agents.
pub async fn after_delete(
    service: &PgService,
    read: &DeletedResources,
    deleted_ids: &[Uuid],
    props: &InteractionProps,
) {
    let gone: BTreeSet<String> = deleted_ids.iter().map(Uuid::to_string).collect();
    if gone.is_empty() {
        return;
    }
    for fix in &read.fixes {
        let Some(resource_id) = fix
            .get(read.deleted.fix_column())
            .and_then(relation_id::read)
            .map(|id| id.to_ascii_lowercase())
            .filter(|id| gone.contains(id))
        else {
            continue;
        };
        let name = read
            .names
            .get(&resource_id)
            .map(String::as_str)
            .unwrap_or_default();
        let dismissed = dismiss(service, read.deleted, fix, name, props.user_id.as_deref()).await;
        if let Err(error) = dismissed {
            let fix = fix.get("_id").and_then(relation_id::read);
            tracing::error!(
                "Could not dismiss AI fix {} of a deleted resource: {error}",
                fix.unwrap_or_default()
            );
        }
    }
    if read.deleted != Deleted::KubernetesClusters {
        let ids: Vec<String> = gone.into_iter().collect();
        if let Err(error) = delete_agents(service, read.deleted, &ids).await {
            tracing::error!("Could not delete the AI agents of deleted resources: {error}");
        }
    }
}

/// How many of a fix's commands ran, or began to: one that was skipped never did. A plan that is
/// none of the fixes' says of none.
fn commands_run(plan: Option<&Value>) -> usize {
    let commands = plan
        .and_then(|plan| plan.get("commands"))
        .and_then(Value::as_array);
    commands.map_or(0, |commands| {
        commands
            .iter()
            .filter_map(|command| command.get("execution")?.get("status")?.as_str())
            .filter(|status| *status != "Skipped")
            .count()
    })
}

/// What a fix of something deleted, called `noun`, is dismissed with: that it is gone, and what
/// had been done on it (`getDeletedResourceNote`). `commands` is what its commands are called.
fn note(noun: &str, name: &str, commands: &str, commands_run: usize) -> String {
    let named = if name.is_empty() {
        String::new()
    } else {
        format!(" \"{name}\"")
    };
    let what = if commands_run > 0 {
        format!(
            "{commands_run} command(s) had already run on it before; nothing was rolled back and no further command will run."
        )
    } else {
        format!("None of its {commands} ran, and none will.")
    };
    format!("**Dismissed: the {noun}{named} this remediation was for was deleted.** {what}")
}

/// Dismisses one fix as a person would, unless it has moved on since it was read, with what the
/// AI said of it kept after the note.
async fn dismiss(
    service: &PgService,
    deleted: Deleted,
    fix: &PgRow,
    name: &str,
    deleted_by: Option<&str>,
) -> Result<(), DbError> {
    let (Some(id), Some(status)) = (fix.get("_id"), fix.get("status")) else {
        return Ok(());
    };
    let (noun, commands) = match deleted {
        Deleted::KubernetesClusters => ("Kubernetes cluster", "kubectl commands"),
        Deleted::Resources(_) | Deleted::CloudAccounts => {
            let kind = fix
                .get("resourceType")
                .and_then(Value::as_str)
                .and_then(AiResourceType::from_name);
            (
                kind.map_or("resource", AiResourceType::sentence_name),
                "commands",
            )
        }
    };
    let note = note(noun, name, commands, commands_run(fix.get("commandPlan")));
    let rationale = fix
        .get("rationaleMarkdown")
        .and_then(Value::as_str)
        .filter(|rationale| !rationale.is_empty());
    let mut set: PgRow = [
        ("status", json!("Dismissed")),
        ("dismissedAt", json!(Utc::now().to_rfc3339())),
        (
            "rationaleMarkdown",
            json!(rationale.map_or_else(
                || note.clone(),
                |rationale| format!("{note}\n\n{rationale}")
            )),
        ),
    ]
    .into_iter()
    .map(|(column, value)| (column.to_string(), value))
    .collect();
    if let Some(user_id) = deleted_by {
        set.insert("dismissedByUserId".to_string(), json!(user_id));
    }
    // Held to the state it was read in: a fix that moved on meanwhile is left as it is.
    let query: Map<String, Value> = [("_id", id.clone()), ("status", status.clone())]
        .into_iter()
        .map(|(column, value)| (column.to_string(), value))
        .collect();
    service
        .update_one_by(
            table("AutoRemediationSuggestion")?,
            query,
            set,
            &InteractionProps::root(),
        )
        .await?;
    Ok(())
}

/// The AI agents of the resources (`ResourceAiAgentService.deleteAgentsForResources`): not held
/// to a project, as the ids are those the delete, held to its own, removed.
async fn delete_agents(
    service: &PgService,
    deleted: Deleted,
    ids: &[String],
) -> Result<(), DbError> {
    let delete = DeleteBy::new(deleted.rows_about(ids), InteractionProps::root());
    service.delete_by(table("ResourceAiAgent")?, delete).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dismissed_fix_says_what_had_been_done_on_the_resource() {
        assert_eq!(
            note("database server", "orders", "commands", 0),
            "**Dismissed: the database server \"orders\" this remediation was for was deleted.** None of its commands ran, and none will."
        );
        assert_eq!(
            note("AWS account", "", "commands", 2),
            "**Dismissed: the AWS account this remediation was for was deleted.** 2 command(s) had already run on it before; nothing was rolled back and no further command will run."
        );
    }

    #[test]
    fn a_fix_is_found_by_what_it_is_for() {
        let ids = ["a".to_string()];
        assert_eq!(
            Value::Object(Deleted::KubernetesClusters.rows_about(&ids)),
            json!({ "kubernetesClusterId": { "_type": "Includes", "value": ["a"] } })
        );
        assert_eq!(
            Value::Object(Deleted::Resources(AiResourceType::Host).rows_about(&ids)),
            json!({
                "resourceId": { "_type": "Includes", "value": ["a"] },
                "resourceType": { "_type": "Includes", "value": ["Host"] }
            })
        );
    }

    #[test]
    fn a_command_that_was_skipped_did_not_run() {
        let plan = json!({ "commands": [
            { "command": "a", "execution": { "status": "Succeeded" } },
            { "command": "b", "execution": { "status": "Skipped" } },
            { "command": "c", "execution": { "status": "Running" } },
            { "command": "d" }
        ]});
        assert_eq!(commands_run(Some(&plan)), 2);
        assert_eq!(commands_run(Some(&Value::Null)), 0);
        assert_eq!(commands_run(None), 0);
    }
}
