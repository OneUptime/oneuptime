//! Whether a command of a fix may run where its plan says, as that cluster or resource is set up
//! now (Node's `CommandPlanExecutor.getDenyReason`, `getClusterExecutionRefusal` and
//! `getResourceExecutionRefusal`).
//!
//! A plan is approved hours after it was composed, and undone at the end of its window: what an
//! operator chose since wins. Fixes turned off there, an agent that was replaced, or a cloud
//! resource that its account's inventory no longer lists ([`super::cloud_targets`]) stop the
//! command. An undo runs with nobody watching, so it also has to be one OneUptime AI may make
//! there without asking; one that is not is left for a person. What cannot be read is a no.
//!
//! What may run on a Runner without asking is what the rule's command allowlist names. So the undo
//! of a command that ran there without asking has to be named by it too; the undo of one a person
//! approved was approved with it.
//!
//! The same is asked before an approval is kept ([`refusal_of_approval`]): a fix whose agent is
//! away waits until it is back.

use ou_resource_policy::{shell, AutoExecutionVerdict, ResourceCommandTier};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::agent_job::REMOVED_SSH_COMMAND_MESSAGE;
use super::cloud_targets::{check_change, ChangeCheck};
use super::cluster_executor::{self, KUBERNETES_AI_AGENT};
use super::command_plan::{CommandPlan, CommandStepType, PlanCommand};
use super::command_policy::rule_allowlist;
use super::resource_type::AiResourceType;
use super::suggestion::Suggestion;

/// What a command is run for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Nothing yet: a person is about to approve the fix.
    Approval,
    /// The fix itself, which a person approved.
    Fix,
    /// Undoing it, with nobody asked.
    Undo,
}

/// Why `text` may never run, whoever approves it: the rules of where it runs, as they are now
/// (`getDenyReason`), which what runs it asks once more before it starts. One over SSH never runs
/// any more.
pub fn denied(command: &PlanCommand, text: &str) -> Option<String> {
    match command.step_type {
        CommandStepType::Bash => shell::deny_reason(text),
        CommandStepType::Kubectl => {
            let judged = ou_kubectl_policy::evaluate_command(text);
            (judged.tier == ou_kubectl_policy::KubectlCommandTier::Denied).then_some(judged.reason)
        }
        CommandStepType::ResourceCommand => {
            let kind = command.resource_type?.to_policy_type();
            let judged = ou_resource_policy::evaluate_command(kind, text);
            (judged.tier == ResourceCommandTier::Denied).then_some(judged.reason)
        }
        CommandStepType::Ssh => Some(REMOVED_SSH_COMMAND_MESSAGE.to_string()),
    }
}

/// How a cluster or a resource lets OneUptime AI change it now.
struct Access {
    name: String,
    /// `Disabled`, `RequireApproval`, `Automatic` or `BypassApproval`.
    mode: String,
    allowlist: Vec<String>,
    /// Whether the project has OneUptime AI on.
    is_ai_on: bool,
    /// What runs its commands.
    agent: Option<Agent>,
}

/// What runs the commands of a cluster or a resource.
struct Agent {
    id: Uuid,
    /// Why it takes none now; none when it does.
    refuses: Option<String>,
}

impl Access {
    /// The cluster `id` in the project of `fix`: its Kubernetes AI agent runs its commands, or
    /// the Runner in it.
    async fn of_cluster(
        pool: &PgPool,
        fix: &Suggestion,
        id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let cluster = cluster_executor::of_cluster(pool, fix.project_id, id).await?;
        let agent = cluster
            .and_then(|cluster| cluster.executor)
            .map(|executor| Agent {
                id: executor.id,
                refuses: executor.refusal(),
            });
        let allowlist = "aiKubectlCommandAllowlist";
        Self::read(pool, fix, "KubernetesCluster", allowlist, agent, id).await
    }

    /// The resource `id` of the kind `kind` in the project of `fix`, with its agent.
    async fn of_resource(
        pool: &PgPool,
        fix: &Suggestion,
        kind: AiResourceType,
        id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let agent: Option<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "connectionStatus" FROM "ResourceAiAgent"
               WHERE "resourceId" = $1 AND "resourceType" = $2 AND "projectId" = $3
                 AND "deletedAt" IS NULL
               ORDER BY "lastAliveAt" DESC NULLS LAST LIMIT 1"#,
        )
        .bind(id)
        .bind(kind.as_str())
        .bind(fix.project_id)
        .fetch_optional(pool)
        .await?;
        let agent = agent.map(|(id, status)| Agent {
            id,
            refuses: (status.as_deref() != Some("connected"))
                .then(|| not_connected(kind.agent_display_name())),
        });
        Self::read(pool, fix, kind.table(), "aiCommandAllowlist", agent, id).await
    }

    /// Reads the row `id` of `table` in the project of `fix`, whose commands `agent` runs.
    async fn read(
        pool: &PgPool,
        fix: &Suggestion,
        table: &str,
        allowlist: &str,
        agent: Option<Agent>,
        id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT place."name", place."aiRemediationMode", place."{allowlist}" AS "allowlist",
                      COALESCE(project."enableAi", TRUE) AS "isAiOn"
               FROM "{table}" place
               INNER JOIN "Project" project
                 ON project."_id" = place."projectId" AND project."deletedAt" IS NULL
               WHERE place."_id" = $1 AND place."projectId" = $2 AND place."deletedAt" IS NULL"#
        )))
        .bind(id)
        .bind(fix.project_id)
        .fetch_optional(pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let allowlist: Option<Value> = row.try_get("allowlist")?;
        Ok(Some(Self {
            name: row.try_get("name")?,
            mode: row.try_get("aiRemediationMode")?,
            allowlist: entries(allowlist.as_ref()),
            is_ai_on: row.try_get("isAiOn")?,
            agent,
        }))
    }

    /// Why no command may run on `what` ('cluster "prod"') at all now, or only another agent
    /// than the plan's reaches it.
    fn refusal(&self, what: &str, agent_name: &str, command: &PlanCommand) -> Option<String> {
        let no_longer = |why: &str| Some(format!("{what} no longer allows AI remediation ({why})"));
        if self.mode == "Disabled" {
            return no_longer("AI fixes are turned off for it");
        }
        if !self.is_ai_on {
            return no_longer("AI is disabled for this project");
        }
        let Some(agent) = &self.agent else {
            return no_longer(&not_connected(agent_name));
        };
        if !agent
            .id
            .to_string()
            .eq_ignore_ascii_case(&command.runner_id)
        {
            return Some(if command.is_for_the_clusters_runner() {
                let runner = &command.runner_name_snapshot;
                format!("{what} is no longer reached through Runner \"{runner}\", which this plan was composed for")
            } else {
                format!("{what} is no longer reached through the {agent_name} this plan was composed for (the agent was reset or replaced)")
            });
        }
        agent.refuses.as_deref().and_then(no_longer)
    }
}

/// Why nothing runs a command while the agent `name` is away.
fn not_connected(name: &str) -> String {
    format!("its {name} is not connected")
}

/// The entries of a cluster's or a resource's allowlist as it is stored.
fn entries(allowlist: Option<&Value>) -> Vec<String> {
    allowlist
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// Why `text` may not undo a command `fix` ran on a Runner without asking: the allowlist of its
/// rule, as it is now, does not name it. None when it does.
async fn refusal_of_rule(pool: &PgPool, fix: &Suggestion, text: &str) -> Option<String> {
    let allowlist: Result<Option<Option<Value>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT "commandAllowlist" FROM "AutoRemediationRule"
            WHERE "_id" = $1 AND "projectId" = $2"#,
    )
    .bind(fix.auto_remediation_rule_id)
    .bind(fix.project_id)
    .fetch_optional(pool)
    .await;
    let allowlist = match allowlist {
        Ok(allowlist) => rule_allowlist(allowlist.flatten()),
        Err(error) => {
            tracing::error!(
                suggestion_id = %fix.id,
                %error,
                "whether a rule still allows an undo could not be read"
            );
            return Some("could not confirm that the rule still allows this change".to_string());
        }
    };
    let judged = shell::evaluate(text, &allowlist);
    if judged.verdict == AutoExecutionVerdict::AutoApproved {
        return None;
    }
    Some(format!(
        "the rule no longer allows this change unattended: {}",
        without_closing_full_stop(&judged.reason)
    ))
}

/// Why the Runner of `command` takes no command of OneUptime AI; none when it does. One that is
/// away takes none to be approved for it; while a fix runs, it may be back in time.
async fn refusal_of_runner(
    pool: &PgPool,
    fix: &Suggestion,
    command: &PlanCommand,
    purpose: Purpose,
) -> Option<String> {
    let runner: Result<Option<(String, bool, bool)>, sqlx::Error> = sqlx::query_as(
        r#"SELECT "name", "canRunAiCommands",
                  "connectionStatus" IS NOT DISTINCT FROM 'connected'
             FROM "Runner"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
              AND lower("name") NOT LIKE 'kubernetes-agent/%'"#,
    )
    .bind(Uuid::parse_str(command.runner_id.trim()).ok())
    .bind(fix.project_id)
    .fetch_optional(pool)
    .await;
    match runner {
        Ok(Some((name, true, is_connected))) => (purpose == Purpose::Approval && !is_connected)
            .then(|| format!("Runner \"{name}\" is not connected")),
        Ok(Some((name, false, _))) => Some(format!(
            "Runner \"{name}\" no longer runs commands of OneUptime AI"
        )),
        Ok(None) => Some(format!(
            "Runner \"{}\" no longer exists in this project",
            command.runner_name_snapshot
        )),
        Err(error) => {
            tracing::error!(
                suggestion_id = %fix.id,
                %error,
                "whether a Runner still takes a command could not be read"
            );
            Some(format!(
                "could not confirm that Runner \"{}\" still runs commands of OneUptime AI",
                command.runner_name_snapshot
            ))
        }
    }
}

/// Why `text` may not change what it names in `label`, the cloud account `account` of type
/// `kind`; none when its inventory lists that, and for any other resource.
async fn refusal_of_inventory(
    pool: &PgPool,
    fix: &Suggestion,
    (kind, account): (AiResourceType, Uuid),
    label: &str,
    text: &str,
) -> Option<String> {
    match check_change(pool, fix.project_id, kind.to_policy_type(), account, text).await {
        Ok(ChangeCheck::NoChange | ChangeCheck::Listed(_)) => None,
        Ok(ChangeCheck::Refused(why)) => Some(without_closing_full_stop(&why).to_string()),
        Err(error) => {
            tracing::error!(
                suggestion_id = %fix.id,
                %error,
                "whether a cloud account lists the resource of a change could not be read"
            );
            Some(format!(
                "could not confirm that the inventory of {label} lists the resource this changes"
            ))
        }
    }
}

/// Why the approval of `plan`, the commands of `fix`, is not kept: the first of them that cannot
/// run where it goes, as that is set up now. None when all of them can.
pub async fn refusal_of_approval(
    pool: &PgPool,
    fix: &Suggestion,
    plan: &CommandPlan,
) -> Option<String> {
    for command in &plan.commands {
        let text = &command.command;
        if let Some(reason) = refusal(pool, fix, command, text, Purpose::Approval).await {
            return Some(format!(
                "Command {} cannot run now: {}. Nothing ran, and the fix still waits. Approve it again once this is put right, or dismiss it.",
                command.sequence,
                without_closing_full_stop(&reason)
            ));
        }
    }
    None
}

/// Why `text` - `command` itself, or its undo - may not run for `fix` where it goes, as that is
/// set up now; none when it may. Each ends without a full stop, for a sentence to end it.
pub async fn refusal(
    pool: &PgPool,
    fix: &Suggestion,
    command: &PlanCommand,
    text: &str,
    purpose: Purpose,
) -> Option<String> {
    let (place, agent_name) = match command.step_type {
        CommandStepType::Kubectl => ("cluster".to_string(), KUBERNETES_AI_AGENT),
        CommandStepType::ResourceCommand => {
            let Some(kind) = command.resource_type else {
                return Some("the resource command names no valid resource".to_string());
            };
            (kind.noun().to_string(), kind.agent_display_name())
        }
        // A Runner has no page that says what OneUptime AI may do through it: a person approved
        // the command and its undo, or the rule's allowlist has to name both.
        CommandStepType::Bash | CommandStepType::Ssh => {
            let refusal = refusal_of_runner(pool, fix, command, purpose).await;
            if refusal.is_none() && purpose == Purpose::Undo && command.was_auto_executed {
                return refusal_of_rule(pool, fix, text).await;
            }
            return refusal;
        }
    };
    let (id, name) = if command.step_type == CommandStepType::Kubectl {
        (
            &command.kubernetes_cluster_id,
            &command.kubernetes_cluster_name_snapshot,
        )
    } else {
        (&command.resource_id, &command.resource_name_snapshot)
    };
    let Some(id) = id.as_deref().and_then(|id| Uuid::parse_str(id).ok()) else {
        return Some(format!("the command names no valid {place}"));
    };
    let label = format!(
        "{place} \"{}\"",
        name.clone().unwrap_or_else(|| id.to_string())
    );
    let access = match command.resource_type {
        None => Access::of_cluster(pool, fix, id).await,
        Some(kind) => Access::of_resource(pool, fix, kind, id).await,
    };
    let access = match access {
        Ok(Some(access)) => access,
        Ok(None) => return Some(format!("{label} no longer exists in this project")),
        Err(error) => {
            tracing::error!(
                suggestion_id = %fix.id,
                %error,
                "whether a command may still run could not be read"
            );
            return Some(format!(
                "could not confirm that {label} still allows AI remediation"
            ));
        }
    };
    let label = format!("{place} \"{}\"", access.name);
    if let Some(refusal) = access.refusal(&label, agent_name, command) {
        return Some(refusal);
    }
    if let Some(kind) = command.resource_type {
        let refusal = refusal_of_inventory(pool, fix, (kind, id), &label, text).await;
        if refusal.is_some() {
            return refusal;
        }
    }
    if purpose != Purpose::Undo {
        return None;
    }
    let bypasses_approval = access.mode == "BypassApproval";
    let reason = if command.step_type == CommandStepType::Kubectl {
        ou_kubectl_policy::refusal_unattended(text, &access.allowlist, bypasses_approval)?
    } else if let Some(kind) = command.resource_type {
        let verdict = ou_resource_policy::evaluate_for_auto_execution(
            kind.to_policy_type(),
            text,
            &access.allowlist,
            bypasses_approval,
        );
        match verdict.verdict {
            ou_resource_policy::AutoExecutionVerdict::AutoApproved => return None,
            ou_resource_policy::AutoExecutionVerdict::RequiresApproval
            | ou_resource_policy::AutoExecutionVerdict::Denied => verdict.reason,
        }
    } else {
        "the resource command names no valid resource".to_string()
    };
    Some(format!(
        "{label} no longer allows this change unattended (its AI remediation mode is now {}): {}",
        access.mode,
        without_closing_full_stop(&reason)
    ))
}

/// `text` for a sentence that ends it (`withoutClosingFullStop`).
pub fn without_closing_full_stop(text: &str) -> &str {
    let text = text.trim_end();
    text.strip_suffix('.').map_or(text, str::trim_end)
}
