//! Reads the object a kubectl fix changes, through its cluster's AI agent: who declares it
//! before the fix, what the fix changed on it after, and whether that still stands while the fix
//! is watched (Node's `GitOpsInspector`).
//!
//! A read accompanies a fix and never fails it: what cannot be read is not known, and the
//! incident's monitors still decide.

use chrono::Utc;
use ou_kubectl_policy::{evaluate_command, named_object, KubectlCommandTier, NamedObject};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use super::agent_job::{read_through_agent, AgentJob, Ran};
use super::command_plan::{CommandStepType, PlanCommand};
use super::git_ops::{CommandGitOps, RevertWatch};
use super::git_ops_owner::{maker_of, owner_of};
use super::revert_watch::watch_of;
use super::suggestion::Suggestion;

/// The kinds that are never read: a pod is its workload's, a Secret is nobody's to read, and an
/// application's manifests declare no event, node or namespace.
const NEVER_READ: [&str; 5] = ["pod", "secret", "event", "node", "namespace"];
/// How far what made an object is followed: a ReplicaSet's Deployment, a Job's CronJob.
const MAX_MAKERS: usize = 3;

/// What a read of an object found.
enum Read {
    /// The object.
    Found(Box<Value>),
    /// It is not there.
    Gone,
    /// Nobody can tell.
    Unknown,
}

/// The object a fix changes, as it was before it ran.
#[derive(Debug, Clone)]
pub struct Inspection {
    target: NamedObject,
    namespace: String,
    before: Value,
    /// Who declares it, and what they do with the change.
    pub git_ops: Option<CommandGitOps>,
}

/// The one object a kubectl change names, and its namespace, when it is one that is read
/// (`getWatchTarget`).
fn target_of(command: &PlanCommand) -> Option<(NamedObject, String)> {
    if command.step_type != CommandStepType::Kubectl {
        return None;
    }
    let judged = evaluate_command(&command.command);
    if matches!(
        judged.tier,
        KubectlCommandTier::Denied | KubectlCommandTier::Read
    ) {
        return None;
    }
    let namespace = judged.namespace?;
    let target = named_object(&judged.args)?;
    let is_read = !NEVER_READ.contains(&target.kind.as_str())
        && ou_kubectl_policy::kubectl_write_scope::get_cluster_scoped_kind(&target.raw_kind)
            .is_none();
    is_read.then_some((target, namespace))
}

/// Reads `kind/name` through the agent of `command`'s cluster, as the step `step` of `fix`
/// (`readObject`).
async fn read(
    pool: &PgPool,
    fix: &Suggestion,
    command: &PlanCommand,
    (kind, name, namespace): (&str, &str, &str),
    step: &str,
) -> Result<Read, sqlx::Error> {
    let cluster = command
        .kubernetes_cluster_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    let Some(cluster) = cluster else {
        return Ok(Read::Unknown);
    };
    let text = format!("kubectl get {kind}/{name} -n {namespace} -o json --show-managed-fields");
    let Some(job) = read_through_agent(pool, fix, cluster, &text, step).await? else {
        return Ok(Read::Unknown);
    };
    Ok(found(&job))
}

/// What the job of a read printed.
fn found(job: &AgentJob) -> Read {
    let printed = job.output.as_deref().unwrap_or_default();
    if job.succeeded() {
        let object = printed.strip_prefix("[stdout]\n").unwrap_or(printed);
        let object = object
            .rsplit_once("\n[stderr]\n")
            .map_or(object, |(object, _)| object);
        return match serde_json::from_str::<Value>(object.trim()) {
            Ok(object) if object.is_object() => Read::Found(Box::new(object)),
            _ => Read::Unknown,
        };
    }
    let said = format!(
        "{printed}\n{}",
        job.error_message.as_deref().unwrap_or_default()
    );
    let is_gone = said.contains("(NotFound)") || said.to_lowercase().contains("not found");
    if job.ran() == Ran::ToItsEnd && is_gone {
        Read::Gone
    } else {
        Read::Unknown
    }
}

/// Reads the object `command` changes, before it runs, and who declares it: the object itself,
/// or - for one a controller made - the workload it belongs to (`inspectCommand`). None when the
/// command names no object that is read, or it cannot be read, and for a fix no OneUptime AI
/// run composed: the reads are steps of that run (`inspectBeforeRun`).
pub async fn inspect(pool: &PgPool, fix: &Suggestion, command: &PlanCommand) -> Option<Inspection> {
    fix.ai_run_id?;
    let (target, namespace) = target_of(command)?;
    let step = |part: &str| format!("ai-gitops-approved-{}-{part}", command.sequence);
    let object = (
        target.raw_kind.as_str(),
        target.name.as_str(),
        namespace.as_str(),
    );
    let before = match read(pool, fix, command, object, &step("before")).await {
        Ok(Read::Found(before)) => *before,
        Ok(Read::Gone | Read::Unknown) => return None,
        Err(error) => {
            log_unread(fix, &error);
            return None;
        }
    };
    let mut declared = (target.kind.clone(), target.name.clone(), before.clone());
    let mut owner = owner_of(&before);
    for hop in 1..=MAX_MAKERS {
        if owner.is_some() {
            break;
        }
        let Some((kind, name)) = maker_of(&declared.2) else {
            break;
        };
        if NEVER_READ.contains(&kind.as_str()) {
            break;
        }
        let object = (kind.as_str(), name.as_str(), namespace.as_str());
        let Ok(Read::Found(maker)) =
            read(pool, fix, command, object, &step(&format!("owner-{hop}"))).await
        else {
            break;
        };
        owner = owner_of(&maker);
        declared = (kind, name, *maker);
    }
    let (kind, name, object) = declared;
    let git_ops = owner.map(|owner| {
        CommandGitOps::of_change(&target, &object, owner, (kind, name, namespace.clone()))
    });
    Some(Inspection {
        target,
        namespace,
        before,
        git_ops,
    })
}

impl Inspection {
    /// What `command` changed on the object, read again now that it ran, for verification to
    /// watch (`captureRevertWatch`); none when it cannot be read, or nothing a later read could
    /// see changed.
    pub async fn changed(
        &self,
        pool: &PgPool,
        fix: &Suggestion,
        command: &PlanCommand,
    ) -> Option<RevertWatch> {
        let object = (
            self.target.raw_kind.as_str(),
            self.target.name.as_str(),
            self.namespace.as_str(),
        );
        let step = format!("ai-gitops-approved-{}-after", command.sequence);
        let after = match read(pool, fix, command, object, &step).await {
            Ok(Read::Found(after)) => Some(*after),
            Ok(Read::Gone) => None,
            Ok(Read::Unknown) => return None,
            Err(error) => {
                log_unread(fix, &error);
                return None;
            }
        };
        watch_of(
            &self.target,
            &self.namespace,
            &self.before,
            after.as_ref(),
            Utc::now(),
        )
    }
}

/// The fields of `watch` that are back at what they were before the fix, as the object is now;
/// none when it cannot be read (`checkRevertWatch`).
pub async fn put_back_now(
    pool: &PgPool,
    fix: &Suggestion,
    command: &PlanCommand,
    watch: &RevertWatch,
) -> Option<Vec<String>> {
    let object = (
        watch.kind.as_str(),
        watch.name.as_str(),
        watch.namespace.as_str(),
    );
    let step = format!("ai-gitops-verify-{}", command.sequence);
    match read(pool, fix, command, object, &step).await {
        Ok(Read::Found(now)) => Some(watch.put_back(Some(&now))),
        Ok(Read::Gone) => Some(watch.put_back(None)),
        Ok(Read::Unknown) => None,
        Err(error) => {
            log_unread(fix, &error);
            None
        }
    }
}

fn log_unread(fix: &Suggestion, error: &sqlx::Error) {
    tracing::error!(
        suggestion_id = %fix.id,
        %error,
        "the object a fix changes could not be read"
    );
}

#[cfg(test)]
#[path = "git_ops_inspector_tests.rs"]
mod coverage_tests;
