//! A kubectl fix made to last where its workload is declared, by OneUptime on its own (Node's
//! `GitOpsLastingFixTrigger`).
//!
//! A kubectl change to what Argo CD or Flux declares does not last: the controller applies git
//! again. So once a fix's step is such a change - one Argo CD or Flux puts back on its own, or
//! one its verification found put back - OneUptime finds the repository that declares the
//! workload and, as the project's and the rule's settings say, either starts the Code task that
//! makes the same change there, or proposes it on the fix's card for a person to open with a
//! click. The incident's or alert's feed, and so its channels, say which.
//!
//! - At most one per fix: a Code task of the fix's already on its way, or one recorded on its
//!   plan, is the one.
//! - The repository is the one the workload's markers or its files point to, among those the
//!   rules allow. Nothing is done when no repository is evidently it, or two are equally.
//! - A fix for a private incident or alert, or one whose record cannot be read, asks the task
//!   the change alone: the pull request is read by everyone with access to the repository.
//! - Started on its own only once the fix's verification ended - verified, nothing to verify
//!   against, or failed with its undo settled - and never for a fix that was rolled back: until
//!   then it is proposed, whatever the settings say, as a pull request once open cannot be taken
//!   back from here. A proposal whose fix was then rolled back is withdrawn, once, and the feed
//!   says so.
//!
//! Each step is a side effect: what goes wrong is logged, and the fix stays as it was settled.

use std::collections::HashSet;
use std::time::Duration as StdDuration;

use chrono::Utc;
use ou_code_host::allowance::{
    get_code_repository_allowance, CodeRepositoryAllowance, EVERY_CODE_REPOSITORY,
    NO_CODE_REPOSITORY,
};
use ou_code_host::declared_code::{DeclaredCodeOwnerCandidate, DeclaredCodeOwnerReason};
use ou_db_pg::server_products::ProductKey;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Value};
use sqlx::pool::PoolConnection;
use sqlx::{PgPool, Postgres, Row};
use uuid::Uuid;

use super::command_plan::{
    CommandPlan, CommandRunStatus, CommandStepType, PlanCommand, RollbackStatus,
};
use super::declared_code_change::{
    git_ops_declared_code_change_request, lasting_git_ops_change,
    read_declared_code_change_task_context, DeclaredCodeChangeTaskContext, LastingGitOpsChange,
    RequestReason,
};
use super::feed::{say, FixNote};
use super::git_ops::{
    CommandGitOps, GitOpsController, GitOpsLastingFix, LastingFixReason, LastingFixStatus,
    RevertWatch,
};
use super::stored_plan::change;
use super::suggestion::{Subject, Suggestion, VerificationStatus};
use super::{iso_time, RemediationServices};
use crate::ai_rules::{pull_request_rules, RuleEntity};
use crate::code_fix::automatic_pull_requests::{
    decide, describe, AutomaticFixPullRequest, AutomaticFixPullRequestDecision,
};
use crate::code_fix::fix_from_incident::project_switches;
use crate::code_task::{CodeTaskApiState, DECLARED_CODE_ROLLED_BACK_MESSAGE};

/// The lock a fix's lasting pull request is decided under (`LOCK_NAMESPACE`).
const LOCK_NAMESPACE: &str = "GitOpsLastingFixTrigger";
/// How long the lock is waited for before going on without it (`LOCK_ACQUIRE_TIMEOUT_MS`).
const LOCK_ACQUIRE_TIMEOUT: StdDuration = StdDuration::from_secs(5);
/// How often the lock is asked for while waiting.
const LOCK_RETRY: StdDuration = StdDuration::from_millis(100);
/// The most of a fix's Code tasks read for one on its way (`MAX_EXISTING_TASKS_CHECKED`).
const MAX_EXISTING_TASKS_CHECKED: i64 = 25;
/// What a GitOps step's task keeps as the kind of what it changes.
const KUBERNETES_CLUSTER: &str = "KubernetesCluster";

/// Why a lasting pull request OneUptime could open on its own was proposed instead
/// (`LASTING_FIX_WAITS_FOR_VERIFICATION_REASON`).
pub const LASTING_FIX_WAITS_FOR_VERIFICATION_REASON: &str = "The fix's verification has not ended: its lasting GitOps pull request is opened on its own only once it has, and never for a fix that was rolled back.";

/// Why nothing was done for a fix's lasting pull request (`GitOpsLastingFixSkipReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastingFixSkip {
    /// No step of it is a change a GitOps controller puts back.
    NotEligible,
    /// It was rolled back: its change is not one to keep.
    RolledBack,
    /// Enable AI is off, or the project is gone.
    AiDisabled,
    /// The server has Code switched off.
    CodeProductDisabled,
    /// This server's jobs were given no Code to ask in.
    CodeNotServed,
    /// The project has no repository the rules allow.
    NoRepositories,
    /// No repository is evidently the one that declares the workload.
    NoMatchingRepository,
    /// Two are equally likely.
    AmbiguousRepository,
    /// The repository found is gone.
    RepositoryNotFound,
    /// Something failed; it was logged.
    Error,
}

/// What came of a fix's lasting pull request (`GitOpsLastingFixTriggerResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LastingFixOutcome {
    /// Its Code task was started.
    Enqueued {
        /// The task.
        task_id: Uuid,
        /// The repository it works in.
        repository_id: Uuid,
        /// The step it keeps.
        sequence: i64,
    },
    /// It was proposed on the fix's card, for this reason.
    Proposed {
        /// Why it was not started on its own.
        reason: String,
        /// The repository it would go to.
        repository_id: Uuid,
        /// The step it would keep.
        sequence: i64,
    },
    /// The proposal of the fix, which was then rolled back, was withdrawn.
    Withdrawn {
        /// The step it was proposed for.
        sequence: i64,
    },
    /// The fix already has one, started or proposed.
    Deduped,
    /// Nothing was done.
    Skipped(LastingFixSkip),
}

/// Whether a kubectl step's change is one Argo CD or Flux puts back on its own
/// (`GitOpsInspector.isTemporaryGitOpsMutation`).
pub fn is_temporary_git_ops_mutation(git_ops: Option<&CommandGitOps>) -> bool {
    git_ops.is_some_and(|owner| {
        owner.puts_back
            && owner.reconciles_on_its_own
            && matches!(
                owner.controller,
                GitOpsController::ArgoCd | GitOpsController::Flux
            )
    })
}

/// Whether verification found a step's change put back (`revertWatch.putBackAt`).
fn was_put_back(watch: Option<&RevertWatch>) -> bool {
    watch.is_some_and(|watch| {
        watch
            .put_back_at
            .as_deref()
            .is_some_and(|at| !at.is_empty())
    })
}

/// The first kubectl step of `commands` that `reason` is about (`selectTriggerCommand`).
fn select_trigger_command(
    commands: &[PlanCommand],
    reason: LastingFixReason,
) -> Option<&PlanCommand> {
    commands.iter().find(|command| {
        command.step_type == CommandStepType::Kubectl
            && match reason {
                LastingFixReason::ControllerPutBack => was_put_back(command.revert_watch.as_ref()),
                LastingFixReason::TemporaryMutation => {
                    is_temporary_git_ops_mutation(command.git_ops.as_ref())
                }
            }
    })
}

/// Whether a fix's verification ended, so OneUptime may open its lasting pull request on its own
/// (`hasVerificationEnded`): verified, with nothing to verify against, or failed with its undo
/// settled - and not when its verification could not be read.
fn has_verification_ended(
    verification: Option<VerificationStatus>,
    plan: Option<&CommandPlan>,
) -> bool {
    match verification {
        Some(VerificationStatus::Verified | VerificationStatus::Skipped) => true,
        Some(VerificationStatus::Failed) => plan
            .and_then(|plan| plan.rollback_status)
            .is_some_and(|status| status != RollbackStatus::NotAttempted),
        _ => false,
    }
}

/// The lasting pull request a step of `plan` keeps, and the step (`findExistingPlanLastingFix`).
fn recorded_lasting_fix(plan: Option<&CommandPlan>) -> Option<(i64, &GitOpsLastingFix)> {
    plan?.commands.iter().find_map(|command| {
        command
            .git_ops_lasting_fix
            .as_ref()
            .map(|fix| (command.sequence, fix))
    })
}

/// Why no repository was picked on OneUptime's own (`GitOpsOwnerResolution.reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerMiss {
    /// No repository at all.
    NoRepositories,
    /// None with evidence enough.
    NoMatchingRepository,
    /// Two equally likely.
    AmbiguousRepository,
}

/// The repository OneUptime opens a lasting pull request in on its own
/// (`DeclaredCodeOwner.selectAutomaticGitOpsOwner`), failing closed: never one nothing points
/// to, nor the project's only repository for that alone; a workload whose controller is not
/// known needs a repository a marker or a file names; and two that tie are neither.
pub fn select_automatic_owner(
    candidates: &[DeclaredCodeOwnerCandidate],
    has_known_controller: bool,
) -> Result<&DeclaredCodeOwnerCandidate, OwnerMiss> {
    if candidates.is_empty() {
        return Err(OwnerMiss::NoRepositories);
    }
    let is_evidence = |reason: DeclaredCodeOwnerReason| match reason {
        DeclaredCodeOwnerReason::NamedByTag | DeclaredCodeOwnerReason::HasNamedFile => true,
        DeclaredCodeOwnerReason::HasCodeOfKind => has_known_controller,
        DeclaredCodeOwnerReason::OnlyRepository | DeclaredCodeOwnerReason::NoEvidence => false,
    };
    let mut evidenced = candidates
        .iter()
        .filter(|candidate| is_evidence(candidate.reason));
    let top = evidenced.next().ok_or(OwnerMiss::NoMatchingRepository)?;
    if let Some(second) = evidenced.next() {
        if second.reason == top.reason && second.score == top.score {
            return Err(OwnerMiss::AmbiguousRepository);
        }
    }
    Ok(top)
}

/// Whether a lasting pull request may be started on OneUptime's own now, or why it is proposed
/// instead (`AutoEnqueueEligibilityDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Eligibility {
    may_start: bool,
    reason: String,
    llm_provider_id: Option<Uuid>,
}

/// `evaluateAutoEnqueueEligibility`: Enable AI, an incident or alert, the automatic pull
/// request policy, Code's gate, and the repository's open pull request cap.
fn eligibility(
    is_ai_on: bool,
    entity: Option<RuleEntity>,
    policy: Option<&AutomaticFixPullRequestDecision>,
    blocker: Option<&str>,
    is_under_cap: bool,
) -> Eligibility {
    let refused = |reason: String| Eligibility {
        may_start: false,
        reason,
        llm_provider_id: None,
    };
    if !is_ai_on {
        return refused("AI is disabled for this project.".to_string());
    }
    let (Some(entity), Some(policy)) = (entity, policy) else {
        return refused(
            "No incident or alert signal is linked to this remediation suggestion.".to_string(),
        );
    };
    if let Some(blocker) = policy.blocker {
        return refused(describe(blocker, entity, AutomaticFixPullRequest::CodeFix));
    }
    if let Some(blocker) = blocker {
        return refused(blocker.to_string());
    }
    if !is_under_cap {
        return refused(
            "The owning GitOps repository has reached its open AI fix pull request cap."
                .to_string(),
        );
    }
    Eligibility {
        may_start: true,
        reason: String::new(),
        llm_provider_id: policy.llm_provider_id,
    }
}

/// The repositories `allowance` allows, by id; none when it allows every one
/// (`resolveAllowedRepositoryIds`).
fn allowed_ids(allowance: &CodeRepositoryAllowance) -> Option<HashSet<Uuid>> {
    (!allowance.is_every_repository).then(|| {
        allowance
            .repository_ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id.trim()).ok())
            .collect()
    })
}

/// What went wrong while deciding a fix's lasting pull request.
#[derive(Debug, thiserror::Error)]
enum TriggerError {
    #[error("{0}")]
    Database(#[from] sqlx::Error),
    #[error("{0}")]
    Code(#[from] ou_db_pg::DbError),
}

/// The fix as it is stored now (`StoredLastingFixSuggestion`): its plan - what verification
/// recorded on it, and how its undo stands - and its verification, which only a read says.
struct Stored {
    plan: Option<CommandPlan>,
    verification: Option<VerificationStatus>,
}

/// `readStoredSuggestion`: the fix as it is stored, or - when it cannot be read - the plan it was
/// handed, and a verification nobody can say ended.
async fn read_stored(pool: &PgPool, suggestion: &Suggestion) -> Stored {
    let read = sqlx::query(
        r#"SELECT "commandPlan", "verificationStatus" FROM "AutoRemediationSuggestion"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(suggestion.id)
    .bind(suggestion.project_id)
    .fetch_optional(pool)
    .await;
    let handed = || CommandPlan::parse(suggestion.command_plan.as_ref());
    match read {
        Ok(Some(row)) => {
            let plan: Option<Value> = row.try_get("commandPlan").ok().flatten();
            let verification: Option<String> = row.try_get("verificationStatus").ok().flatten();
            Stored {
                plan: match plan.filter(|plan| !plan.is_null()) {
                    Some(plan) => CommandPlan::parse(Some(&plan)),
                    None => handed(),
                },
                verification: verification
                    .as_deref()
                    .and_then(VerificationStatus::from_value),
            }
        }
        Ok(None) => Stored {
            plan: handed(),
            verification: None,
        },
        Err(error) => {
            tracing::debug!(
                suggestion_id = %suggestion.id,
                %error,
                "a fix could not be read again for its lasting pull request; using the plan it was handed"
            );
            Stored {
                plan: handed(),
                verification: None,
            }
        }
    }
}

/// The lock a fix's lasting pull request is decided under, held on its own connection until
/// [`Lock::release`]; none when it could not be had in time, and the trigger goes on without
/// it (`lockSuggestion`).
struct Lock {
    connection: PoolConnection<Postgres>,
    key: String,
}

impl Lock {
    async fn take(pool: &PgPool, suggestion_id: Uuid) -> Option<Self> {
        let key = format!("{LOCK_NAMESPACE}:{suggestion_id}");
        let started = std::time::Instant::now();
        let mut connection = pool.acquire().await.ok()?;
        loop {
            let locked: Result<bool, sqlx::Error> =
                sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtext($1))")
                    .bind(&key)
                    .fetch_one(&mut *connection)
                    .await;
            match locked {
                Ok(true) => return Some(Self { connection, key }),
                Ok(false) if started.elapsed() < LOCK_ACQUIRE_TIMEOUT => {
                    tokio::time::sleep(LOCK_RETRY).await;
                }
                Ok(false) | Err(_) => {
                    tracing::debug!(
                        %suggestion_id,
                        "a fix's lasting pull request is decided without its lock"
                    );
                    return None;
                }
            }
        }
    }

    async fn release(mut self) {
        let unlocked = sqlx::query("SELECT pg_advisory_unlock(hashtext($1))")
            .bind(&self.key)
            .execute(&mut *self.connection)
            .await;
        if unlocked.is_err() {
            // The lock goes with its connection.
            self.connection.detach();
        }
    }
}

/// `triggerAfterVerification`: once the verification of the kubectl fix `suggestion` ended -
/// and, for one that failed it, its undo settled - the lasting pull request OneUptime held back
/// until then: for the first step that ran which verification found put back, else the first
/// that ran which Argo CD or Flux puts back on its own. A step that never ran has nothing to
/// keep; a fix that was rolled back gets nothing, and what was proposed for it is withdrawn.
/// Never fails.
pub async fn after_verification(
    services: &RemediationServices,
    suggestion: &Suggestion,
) -> LastingFixOutcome {
    // No step a GitOps owner declares, or that verification watched: none to make last.
    let handed = CommandPlan::parse(suggestion.command_plan.as_ref());
    let may_last = handed.as_ref().is_some_and(|plan| {
        plan.commands.iter().any(|command| {
            command.step_type == CommandStepType::Kubectl
                && (command.git_ops.is_some() || command.revert_watch.is_some())
        })
    });
    if !may_last {
        return LastingFixOutcome::Skipped(LastingFixSkip::NotEligible);
    }
    let stored = read_stored(&services.pool, suggestion).await;
    if stored
        .plan
        .as_ref()
        .is_some_and(CommandPlan::is_fix_rolled_back)
    {
        return withdraw_proposal(services, suggestion).await;
    }
    // Only a change that ran has anything to keep.
    let ran: Vec<PlanCommand> = stored
        .plan
        .map(|plan| plan.commands)
        .unwrap_or_default()
        .into_iter()
        .filter(|command| {
            command
                .execution
                .as_ref()
                .is_some_and(|run| run.status == CommandRunStatus::Succeeded)
        })
        .collect();
    if let Some(put_back) = select_trigger_command(&ran, LastingFixReason::ControllerPutBack) {
        return trigger_or_log(
            services,
            suggestion,
            put_back,
            LastingFixReason::ControllerPutBack,
        )
        .await;
    }
    match select_trigger_command(&ran, LastingFixReason::TemporaryMutation) {
        Some(command) => {
            trigger_or_log(
                services,
                suggestion,
                command,
                LastingFixReason::TemporaryMutation,
            )
            .await
        }
        None => LastingFixOutcome::Skipped(LastingFixSkip::NotEligible),
    }
}

/// `triggerForTemporaryMutation`: the step `command` of the fix `suggestion` changed what Argo CD
/// or Flux puts back on its own, as it ran: its lasting pull request is proposed - its fix's
/// verification has not ended. Never fails.
pub async fn for_temporary_mutation(
    services: &RemediationServices,
    suggestion: &Suggestion,
    command: &PlanCommand,
) -> LastingFixOutcome {
    if command.step_type != CommandStepType::Kubectl
        || !is_temporary_git_ops_mutation(command.git_ops.as_ref())
    {
        return LastingFixOutcome::Skipped(LastingFixSkip::NotEligible);
    }
    trigger_or_log(
        services,
        suggestion,
        command,
        LastingFixReason::TemporaryMutation,
    )
    .await
}

/// [`trigger`], what went wrong logged.
async fn trigger_or_log(
    services: &RemediationServices,
    suggestion: &Suggestion,
    command: &PlanCommand,
    reason: LastingFixReason,
) -> LastingFixOutcome {
    match trigger(services, suggestion, command, reason).await {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::error!(
                suggestion_id = %suggestion.id,
                project_id = %suggestion.project_id,
                %error,
                "a fix's lasting GitOps pull request could not be decided"
            );
            LastingFixOutcome::Skipped(LastingFixSkip::Error)
        }
    }
}

/// `trigger`: the lasting pull request of the step `command` of the fix `suggestion`, under the
/// fix's lock.
async fn trigger(
    services: &RemediationServices,
    suggestion: &Suggestion,
    command: &PlanCommand,
    reason: LastingFixReason,
) -> Result<LastingFixOutcome, TriggerError> {
    let watch = command.revert_watch.as_ref();
    let Some(change) = lasting_git_ops_change(&command.command, command.git_ops.as_ref(), watch)
    else {
        return Ok(LastingFixOutcome::Skipped(LastingFixSkip::NotEligible));
    };
    let Some(code) = services.code.as_deref() else {
        tracing::debug!(
            suggestion_id = %suggestion.id,
            "no Code to ask in: a fix's lasting GitOps pull request is neither opened nor proposed"
        );
        return Ok(LastingFixOutcome::Skipped(LastingFixSkip::CodeNotServed));
    };
    let lock = Lock::take(&services.pool, suggestion.id).await;
    let decided = decide_under_lock(services, code, suggestion, command, &change, reason).await;
    if let Some(lock) = lock {
        lock.release().await;
    }
    decided
}

/// The lasting pull request of the step `command`, once the fix's lock is held.
async fn decide_under_lock(
    services: &RemediationServices,
    code: &CodeTaskApiState,
    suggestion: &Suggestion,
    command: &PlanCommand,
    change: &LastingGitOpsChange,
    reason: LastingFixReason,
) -> Result<LastingFixOutcome, TriggerError> {
    let pool = &services.pool;
    let project_id = suggestion.project_id;
    // 0. The fix as it stands now: one that was rolled back has no change to keep.
    let stored = read_stored(pool, suggestion).await;
    if stored
        .plan
        .as_ref()
        .is_some_and(CommandPlan::is_fix_rolled_back)
    {
        return Ok(LastingFixOutcome::Skipped(LastingFixSkip::RolledBack));
    }
    // 1. At most one lasting pull request a fix: a task on its way, or one on its plan.
    if has_task_on_its_way(pool, project_id, suggestion.id).await? {
        return Ok(LastingFixOutcome::Deduped);
    }
    let recorded = recorded_lasting_fix(stored.plan.as_ref());
    if recorded
        .is_some_and(|(_, fix)| fix.status == LastingFixStatus::Enqueued && fix.task_id.is_some())
    {
        return Ok(LastingFixOutcome::Deduped);
    }
    // 2. Code on, and Enable AI.
    if let Some(products) = &services.server_products {
        if products
            .off_reason_of_server_work(ProductKey::Code)
            .await
            .is_some()
        {
            return Ok(LastingFixOutcome::Skipped(
                LastingFixSkip::CodeProductDisabled,
            ));
        }
    }
    let subject = suggestion.subject();
    let entity = subject.map(|subject| match subject {
        Subject::Incident(_) => RuleEntity::Incident,
        Subject::Alert(_) => RuleEntity::Alert,
    });
    let switches = match entity {
        Some(entity) => project_switches(pool, project_id, entity).await?,
        None => is_ai_on(pool, project_id).await?.map(|is_ai_on| {
            crate::code_fix::fix_from_incident::ProjectSwitches {
                is_ai_on,
                is_fixing_on: false,
            }
        }),
    };
    let Some(switches) = switches.filter(|switches| switches.is_ai_on) else {
        return Ok(LastingFixOutcome::Skipped(LastingFixSkip::AiDisabled));
    };
    // 3. The automatic pull request policy, and the repositories the rules allow.
    let policy = match (subject, entity) {
        (Some(subject), Some(entity)) => {
            let rules = pull_request_rules(pool, project_id, entity, subject_id(subject)).await;
            Some(decide(
                switches.is_fixing_on,
                rules.as_ref(),
                AutomaticFixPullRequest::CodeFix,
            ))
        }
        _ => None,
    };
    let allowance = match &policy {
        Some(policy) if policy.blocker.is_none() => policy.repositories.clone(),
        _ => match suggestion.auto_remediation_rule_id {
            Some(rule_id) => repositories_of_rule(pool, project_id, rule_id).await,
            None => EVERY_CODE_REPOSITORY,
        },
    };
    let allowed = allowed_ids(&allowance);
    if allowed.as_ref().is_some_and(HashSet::is_empty) {
        return Ok(LastingFixOutcome::Skipped(
            LastingFixSkip::NoMatchingRepository,
        ));
    }
    // 4. The repository that declares the workload, failing closed.
    let candidates = code
        .git_ops_owner_candidates(
            project_id,
            command.git_ops.as_ref(),
            watch_of(command),
            allowed.as_ref(),
        )
        .await?;
    let candidate = match select_automatic_owner(&candidates, command.git_ops.is_some()) {
        Ok(candidate) => candidate,
        Err(miss) => {
            return Ok(LastingFixOutcome::Skipped(match miss {
                OwnerMiss::NoRepositories => LastingFixSkip::NoRepositories,
                OwnerMiss::NoMatchingRepository => LastingFixSkip::NoMatchingRepository,
                OwnerMiss::AmbiguousRepository => LastingFixSkip::AmbiguousRepository,
            }))
        }
    };
    let full_name = candidate.repository.full_name();
    // 5. A private record - or one that cannot be read - is left out of the pull request.
    let private_record = private_record_fail_closed(pool, subject).await;
    // 6. The repository as it is now, Code's gate and the open pull request cap.
    let Some(repository_id) = Uuid::parse_str(&candidate.repository.id).ok() else {
        return Ok(LastingFixOutcome::Skipped(
            LastingFixSkip::RepositoryNotFound,
        ));
    };
    let Some(repository) = code
        .repository_as_oneuptime(project_id, repository_id)
        .await?
    else {
        return Ok(LastingFixOutcome::Skipped(
            LastingFixSkip::RepositoryNotFound,
        ));
    };
    let mut blocker = None;
    let mut is_under_cap = true;
    if policy
        .as_ref()
        .is_some_and(|policy| policy.blocker.is_none())
    {
        blocker = code.blocker_as_oneuptime(project_id, &repository).await;
        if blocker.is_none() {
            is_under_cap = is_under_open_pull_request_cap(pool, project_id, repository_id).await?;
        }
    }
    let eligibility = eligibility(
        switches.is_ai_on,
        entity,
        policy.as_ref(),
        blocker.as_deref(),
        is_under_cap,
    );
    let triggered_at = iso_time(Utc::now());
    let matched_paths = candidate.matched_paths.clone();
    // 7A. Started on its own, once the fix's verification ended.
    if eligibility.may_start && has_verification_ended(stored.verification, stored.plan.as_ref()) {
        let message = git_ops_declared_code_change_request(
            change,
            command.git_ops.as_ref(),
            watch_of(command),
            RequestReason::Triggered(reason),
            command
                .execution
                .as_ref()
                .is_some_and(|run| run.status == CommandRunStatus::Succeeded),
            &matched_paths,
            private_record.is_some(),
        );
        // The incident or alert, as OneUptime reads it - unless it is private.
        let context = match (private_record, subject) {
            (None, Some(subject)) => code.record_context_as_oneuptime(project_id, subject).await,
            _ => Vec::new(),
        };
        let declared = DeclaredCodeChangeTaskContext {
            suggestion_id: suggestion.id,
            sequence: command.sequence,
            resource_type: KUBERNETES_CLUSTER.to_string(),
            resource_id: command.kubernetes_cluster_id.clone().unwrap_or_default(),
            command: command.command.clone(),
            managed_as_code: command
                .git_ops
                .as_ref()
                .map_or_else(|| "GitOps".to_string(), CommandGitOps::describe),
        };
        let task_id = code
            .start_declared_code_change(
                project_id,
                repository_id,
                &message,
                context,
                &declared,
                eligibility.llm_provider_id,
            )
            .await?;
        let lasting = GitOpsLastingFix {
            status: LastingFixStatus::Enqueued,
            trigger_reason: reason,
            repository_id: repository_id.to_string(),
            repository_full_name: full_name.clone(),
            task_id: Some(task_id.to_string()),
            matched_paths,
            triggered_at,
            redacted_private_record: private_record.is_some(),
        };
        record(pool, suggestion.id, command.sequence, lasting).await;
        let page = code.code_task_page_url(project_id, task_id);
        let why = match reason {
            LastingFixReason::ControllerPutBack => {
                "because the GitOps controller reverted the live kubectl change"
            }
            LastingFixReason::TemporaryMutation => {
                "because the live kubectl change is temporary under GitOps reconciliation"
            }
        };
        let markdown = FeedMarkdown::template(
            &[
                "",
                " AI queued a lasting GitOps pull request in ",
                " ",
                ": ",
                ". [View the task](",
                ")",
            ],
            &[
                MarkdownArg::Text(&services.product_name),
                MarkdownArg::Text(&full_name),
                MarkdownArg::Text(why),
                MarkdownArg::Text(&change.sentence),
                MarkdownArg::Text(&page),
            ],
        );
        tell(services, suggestion, markdown.into_string()).await;
        return Ok(LastingFixOutcome::Enqueued {
            task_id,
            repository_id,
            sequence: command.sequence,
        });
    }
    // 7B. Proposed on the fix's card instead.
    let reason_given = if eligibility.may_start {
        LASTING_FIX_WAITS_FOR_VERIFICATION_REASON.to_string()
    } else {
        eligibility.reason
    };
    if recorded.is_some_and(|(_, fix)| fix.status == LastingFixStatus::Proposed) {
        return Ok(LastingFixOutcome::Deduped);
    }
    let proposed = GitOpsLastingFix {
        status: LastingFixStatus::Proposed,
        trigger_reason: reason,
        repository_id: repository_id.to_string(),
        repository_full_name: full_name.clone(),
        task_id: None,
        matched_paths,
        triggered_at,
        redacted_private_record: private_record.is_some(),
    };
    record(pool, suggestion.id, command.sequence, proposed).await;
    let why = match reason {
        LastingFixReason::ControllerPutBack => {
            "the GitOps controller reverted the live kubectl change"
        }
        LastingFixReason::TemporaryMutation => {
            "the live kubectl change is temporary under GitOps reconciliation"
        }
    };
    let markdown = FeedMarkdown::template(
        &[
            "",
            " AI matched ",
            " as the owning GitOps repository (",
            "). Open the remediation card to approve the lasting GitOps pull request with one click: ",
            ".",
        ],
        &[
            MarkdownArg::Text(&services.product_name),
            MarkdownArg::Text(&full_name),
            MarkdownArg::Text(why),
            MarkdownArg::Text(&change.sentence),
        ],
    );
    tell(services, suggestion, markdown.into_string()).await;
    Ok(LastingFixOutcome::Proposed {
        reason: reason_given,
        repository_id,
        sequence: command.sequence,
    })
}

/// What a step's change was watched as, once it ran.
fn watch_of(command: &PlanCommand) -> Option<&RevertWatch> {
    command.revert_watch.as_ref()
}

/// The id of the record a fix is for.
const fn subject_id(subject: Subject) -> Uuid {
    match subject {
        Subject::Incident(id) | Subject::Alert(id) => id,
    }
}

/// `withdrawProposal`: the lasting pull request proposed for a fix that was then rolled back is
/// withdrawn on its plan, and the feed says so - once. Read again under the lock a proposal is
/// recorded under, so one recorded while the fix was being rolled back is withdrawn too.
async fn withdraw_proposal(
    services: &RemediationServices,
    suggestion: &Suggestion,
) -> LastingFixOutcome {
    let lock = Lock::take(&services.pool, suggestion.id).await;
    let withdrawn = withdraw_under_lock(services, suggestion).await;
    if let Some(lock) = lock {
        lock.release().await;
    }
    withdrawn
}

async fn withdraw_under_lock(
    services: &RemediationServices,
    suggestion: &Suggestion,
) -> LastingFixOutcome {
    let stored = read_stored(&services.pool, suggestion).await;
    let Some(plan) = stored
        .plan
        .as_ref()
        .filter(|plan| plan.is_fix_rolled_back())
    else {
        return LastingFixOutcome::Skipped(LastingFixSkip::RolledBack);
    };
    let Some((sequence, proposal)) = recorded_lasting_fix(Some(plan))
        .filter(|(_, fix)| fix.status == LastingFixStatus::Proposed)
    else {
        return LastingFixOutcome::Skipped(LastingFixSkip::RolledBack);
    };
    let withdrawn = GitOpsLastingFix {
        status: LastingFixStatus::Withdrawn,
        ..proposal.clone()
    };
    record(&services.pool, suggestion.id, sequence, withdrawn).await;
    let change = plan
        .commands
        .iter()
        .find(|command| command.sequence == sequence)
        .and_then(|command| {
            lasting_git_ops_change(
                &command.command,
                command.git_ops.as_ref(),
                command.revert_watch.as_ref(),
            )
        });
    let markdown = match &change {
        Some(change) => FeedMarkdown::template(
            &[
                "",
                " AI withdrew the lasting GitOps pull request it proposed in ",
                ": ",
                ". ",
                "",
            ],
            &[
                MarkdownArg::Text(&services.product_name),
                MarkdownArg::Text(&proposal.repository_full_name),
                MarkdownArg::Text(&change.sentence),
                MarkdownArg::Text(DECLARED_CODE_ROLLED_BACK_MESSAGE),
            ],
        ),
        None => FeedMarkdown::template(
            &[
                "",
                " AI withdrew the lasting GitOps pull request it proposed in ",
                ". ",
                "",
            ],
            &[
                MarkdownArg::Text(&services.product_name),
                MarkdownArg::Text(&proposal.repository_full_name),
                MarkdownArg::Text(DECLARED_CODE_ROLLED_BACK_MESSAGE),
            ],
        ),
    };
    tell(services, suggestion, markdown.into_string()).await;
    LastingFixOutcome::Withdrawn { sequence }
}

/// `CommandPlanExecutor.recordGitOpsLastingFix`: `lasting` on the step `sequence` of the fix's plan
/// as it is stored now. Logged when it cannot be written.
async fn record(pool: &PgPool, suggestion_id: Uuid, sequence: i64, lasting: GitOpsLastingFix) {
    let written = change(pool, suggestion_id, |plan| {
        if let Some(command) = plan
            .commands
            .iter_mut()
            .find(|command| command.sequence == sequence)
        {
            command.git_ops_lasting_fix = Some(lasting);
        }
    })
    .await;
    if let Err(error) = written {
        tracing::error!(
            %suggestion_id,
            %error,
            "a fix's lasting GitOps pull request could not be recorded on its plan"
        );
    }
}

/// `postFeedNote`: on the fix's incident's or alert's feed, and so in its channels - not while
/// the record's product is switched off on the server.
async fn tell(services: &RemediationServices, suggestion: &Suggestion, markdown: String) {
    let product = match suggestion.subject() {
        Some(Subject::Incident(_)) => ProductKey::Incidents,
        Some(Subject::Alert(_)) => ProductKey::Alerts,
        None => return,
    };
    if let Some(products) = &services.server_products {
        if products.off_reason_of_server_work(product).await.is_some() {
            return;
        }
    }
    say(services, suggestion, FixNote::told(markdown)).await;
}

/// Whether the fix has a Code task of a step's lasting change on its way, or done
/// (`findActiveSuggestionTask`): one that did not fail, stop or go stale.
async fn has_task_on_its_way(
    pool: &PgPool,
    project_id: Uuid,
    suggestion_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "status", "taskContext" FROM "AIRun"
           WHERE "projectId" = $1 AND "runType" = 'CodeFix'
             AND "triggeredByAutoRemediationSuggestionId" = $2 AND "codeTaskId" IS NULL
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(suggestion_id)
    .bind(MAX_EXISTING_TASKS_CHECKED)
    .fetch_all(pool)
    .await?;
    for row in &rows {
        let status: Option<String> = row.try_get("status")?;
        if matches!(status.as_deref(), Some("Error" | "Stale" | "Cancelled")) {
            continue;
        }
        let context: Option<Value> = row.try_get("taskContext")?;
        let declared = context
            .as_ref()
            .and_then(|context| context.get("declaredCodeChange"));
        if read_declared_code_change_task_context(declared).is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Enable AI of the project, unset meaning on; none when it is gone.
async fn is_ai_on(pool: &PgPool, project_id: Uuid) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT COALESCE("enableAi", TRUE) FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
}

/// `RemediationCodeRepositories.forRule`: the repositories the fix's rule names - every one when
/// it names none - failing closed to none when the rule is gone or cannot be read.
async fn repositories_of_rule(
    pool: &PgPool,
    project_id: Uuid,
    rule_id: Uuid,
) -> CodeRepositoryAllowance {
    let read: Result<Option<Vec<Uuid>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT ARRAY(SELECT c."_id" FROM "AutoRemediationRuleCodeRepository" j
                          JOIN "CodeRepository" c ON c."_id" = j."codeRepositoryId"
                         WHERE j."autoRemediationRuleId" = r."_id" AND c."deletedAt" IS NULL
                         ORDER BY c."_id")
             FROM "AutoRemediationRule" r
            WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await;
    match read {
        Ok(Some(ids)) => {
            let named = json!(ids.iter().map(ToString::to_string).collect::<Vec<_>>());
            get_code_repository_allowance(true, &[Some(&named)])
        }
        Ok(None) => NO_CODE_REPOSITORY,
        Err(error) => {
            tracing::error!(%rule_id, %error, "AI: could not read which code repositories an AI rule allows; fixing without code");
            NO_CODE_REPOSITORY
        }
    }
}

/// `getPrivateRecordFailClosed`: the kind of the fix's record when it is private - or when it
/// cannot be read, so nothing private reaches a pull request.
async fn private_record_fail_closed(
    pool: &PgPool,
    subject: Option<Subject>,
) -> Option<&'static str> {
    let (table, id, word) = match subject? {
        Subject::Incident(id) => ("Incident", id, "incident"),
        Subject::Alert(id) => ("Alert", id, "alert"),
    };
    let read: Result<Option<Option<bool>>, sqlx::Error> = sqlx::query_scalar(sqlx::AssertSqlSafe(
        format!(r#"SELECT "isPrivate" FROM "{table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#),
    ))
    .bind(id)
    .fetch_optional(pool)
    .await;
    match read {
        Ok(Some(is_private)) => (is_private == Some(true)).then_some(word),
        Ok(None) => Some(word),
        Err(error) => {
            tracing::warn!(%id, %error, "a fix's record could not be read; it is taken as private");
            Some(word)
        }
    }
}

/// `OpenPullRequestCap.checkForRepository`: whether the repository may have another AI fix pull
/// request open - no cap set, or fewer open than it (0 pauses them).
async fn is_under_open_pull_request_cap(
    pool: &PgPool,
    project_id: Uuid,
    repository_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let limit: Option<Option<i32>> = sqlx::query_scalar(
        r#"SELECT "maxOpenFixPullRequests" FROM "CodeRepository"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(repository_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(limit) = limit.flatten() else {
        return Ok(true);
    };
    if limit <= 0 {
        return Ok(false);
    }
    let open: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIAgentTaskPullRequest"
           WHERE "codeRepositoryId" = $1 AND "pullRequestState" = 'Open' AND "deletedAt" IS NULL"#,
    )
    .bind(repository_id)
    .fetch_one(pool)
    .await?;
    Ok(open < i64::from(limit))
}

#[cfg(test)]
#[path = "lasting_fix_tests.rs"]
mod coverage_tests;
