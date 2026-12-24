//! Whether a command of a fix may run where its plan says, as that cluster or resource is set up
//! now (Node's `CommandPlanExecutor.getDenyReason`, `getClusterExecutionRefusal` and
//! `getResourceExecutionRefusal`).
//!
//! A plan is approved hours after it was composed, and undone at the end of its window: what an
//! operator chose since wins. Fixes turned off there, or an agent that was replaced, stop the
//! command. An undo runs with nobody watching, so it also has to be one OneUptime AI may make
//! there without asking; one that is not is left for a person. What cannot be read is a no.
//!
//! What may run on a Runner without asking is what the rule's command allowlist names. So the undo
//! of a command that ran there without asking has to be named by it too; the undo of one a person
//! approved was approved with it.

use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::command_plan::{CommandStepType, PlanCommand};
use super::command_policy::{evaluate_bash_command, BashPolicyVerdict};
use super::suggestion::Suggestion;

/// What a command is run for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// The fix itself, which a person approved.
    Fix,
    /// Undoing it, with nobody asked.
    Undo,
}

/// Why `text` may never run, whoever approves it: the rules of where it runs, as they are now
/// (`getDenyReason`). A shell command, and a resource's, is judged by what runs it - the Runner,
/// or the resource's agent - before it starts.
pub fn denied(command: &PlanCommand, text: &str) -> Option<String> {
    if command.step_type != CommandStepType::Kubectl {
        return None;
    }
    let judged = ou_kubectl_policy::evaluate_command(text);
    (judged.tier == ou_kubectl_policy::KubectlCommandTier::Denied).then_some(judged.reason)
}

/// How a cluster or a resource lets OneUptime AI change it now.
struct Access {
    name: String,
    /// `Disabled`, `RequireApproval`, `Automatic` or `BypassApproval`.
    mode: String,
    allowlist: Vec<String>,
    /// Whether the project has OneUptime AI on.
    is_ai_on: bool,
    /// Its agent, and whether that is there to take a command.
    agent: Option<(Uuid, bool)>,
}

impl Access {
    /// Reads the row `id` of `table` in the project of `fix`, its agent joined as `agent`.
    async fn read(
        pool: &PgPool,
        fix: &Suggestion,
        table: &str,
        allowlist: &str,
        agent: &str,
        id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT place."name", place."aiRemediationMode", place."{allowlist}" AS "allowlist",
                      COALESCE(project."enableAi", TRUE) AS "isAiOn", agent."_id" AS "agentId",
                      (agent."connectionStatus" = 'connected') AS "isConnected"
               FROM "{table}" place
               INNER JOIN "Project" project
                 ON project."_id" = place."projectId" AND project."deletedAt" IS NULL
               LEFT JOIN LATERAL (
                   SELECT a."_id", a."connectionStatus" FROM {agent} AND a."deletedAt" IS NULL
                   ORDER BY a."lastAliveAt" DESC NULLS LAST LIMIT 1
               ) agent ON TRUE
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
        let agent: Option<Uuid> = row.try_get("agentId")?;
        let is_connected: Option<bool> = row.try_get("isConnected")?;
        Ok(Some(Self {
            name: row.try_get("name")?,
            mode: row.try_get("aiRemediationMode")?,
            allowlist: entries(allowlist.as_ref()),
            is_ai_on: row.try_get("isAiOn")?,
            agent: agent.map(|id| (id, is_connected == Some(true))),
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
        match self.agent {
            Some((id, _)) if !id.to_string().eq_ignore_ascii_case(&command.runner_id) => Some(format!(
                "{what} is no longer reached through the {agent_name} this plan was composed for (the agent was reset or replaced)"
            )),
            Some((_, true)) => None,
            _ => no_longer(&format!("its {agent_name} is not connected")),
        }
    }
}

/// The entries of an allowlist as it is stored.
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
        Ok(allowlist) => entries(allowlist.flatten().as_ref()),
        Err(error) => {
            tracing::error!(
                suggestion_id = %fix.id,
                %error,
                "whether a rule still allows an undo could not be read"
            );
            return Some("could not confirm that the rule still allows this change".to_string());
        }
    };
    let judged = evaluate_bash_command(text, &allowlist);
    if judged.verdict == BashPolicyVerdict::AutoApproved {
        return None;
    }
    Some(format!(
        "the rule no longer allows this change unattended: {}",
        without_closing_full_stop(&judged.reason)
    ))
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
        CommandStepType::Kubectl => ("cluster".to_string(), "Kubernetes AI agent"),
        CommandStepType::ResourceCommand => {
            let Some(kind) = command.resource_type else {
                return Some("the resource command names no valid resource".to_string());
            };
            (kind.noun().to_string(), kind.agent_display_name())
        }
        // A Runner has no page that says what OneUptime AI may do through it: a person approved
        // the command and its undo, or the rule's allowlist has to name both.
        CommandStepType::Bash | CommandStepType::Ssh => {
            if purpose == Purpose::Undo && command.was_auto_executed {
                return refusal_of_rule(pool, fix, text).await;
            }
            return None;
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
        None => {
            let agent = r#""KubernetesAiAgent" a WHERE a."kubernetesClusterId" = place."_id""#;
            Access::read(
                pool,
                fix,
                "KubernetesCluster",
                "aiKubectlCommandAllowlist",
                agent,
                id,
            )
            .await
        }
        Some(kind) => {
            let agent = format!(
                r#""ResourceAiAgent" a WHERE a."resourceId" = place."_id" AND a."resourceType" = '{}'"#,
                kind.as_str()
            );
            Access::read(pool, fix, kind.table(), "aiCommandAllowlist", &agent, id).await
        }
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
    if purpose == Purpose::Fix {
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
