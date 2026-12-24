//! Dry runs of the cloud changes a fix proposes (Node's `CloudChangeDryRun` and
//! `CloudChangeDryRunPlan`).
//!
//! Before a person approves a fix that changes a cloud account - an AWS account, an Azure
//! subscription, a Google Cloud project - OneUptime asks the account's Cloud AI agent to dry-run
//! each change the fix proposes (`cloud dry-run <change>`): the agent checks the change the way it
//! would make it and reads the value it would replace, then stops before the call that makes it.
//! The fix's card shows the answer beside the change (its command's `dryRun`): that it would run,
//! replacing which value, or why it would be refused. A person approves knowing what will happen.
//!
//! A dry run starts when a person asks for one (Dry run again: [`start`], which answers once the
//! changes are marked as being checked) and when a fix is proposed ([`start_for_proposed_plan`]).
//! Either way:
//! - only a plan that waits for approval is dry-run, and an answer is written only while it still
//!   waits, under the fix's row lock: an approval or a dismissal in between wins, and the answer
//!   is dropped. It never writes over what the run of the plan records;
//! - one dry run of a fix at a time: its changes are marked as being checked in one write, and a
//!   dry run asked for while those marks stand is told another is on its way (Node held a lock
//!   for as long);
//! - each change once, in turn, at most [`MAX_PLAN_COMMANDS`] of them, as a job of the fix (origin
//!   `AiRemediation`, step `ai-dry-run-<n>`) for the agent the plan was composed for, held to
//!   Enable AI, the account's AI fixes, its agent and a brake of its own
//!   ([`MAX_DRY_RUNS_PER_PROJECT_PER_HOUR`]), so dry runs never spend the brake the fixes need;
//! - it changes nothing, and never fails: what it did is what it writes.

use chrono::{DateTime, Duration, Utc};
use ou_model_hooks::js;
use ou_resource_policy::cloud_catalog::{
    is_cloud_change_operation, parse_cloud_command, read_cloud_dry_run_verdict,
    read_cloud_replaced_value, without_cloud_dry_run_verdict, CloudDryRunVerdict, CloudProvider,
    CLOUD_DRY_RUN_OPERATION_NAME, CLOUD_PROGRAM,
};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use super::agent_job::{self, AgentJob};
use super::command_access::{self, Purpose};
use super::command_plan::{
    CommandPlan, CommandStepType, CommandTier, PlanCommand, MAX_PLAN_COMMANDS,
};
use super::iso_time;
use super::resource_type::AiResourceType;
use super::stored_plan;
use super::suggestion::{Suggestion, SuggestionStatus, SuggestionType, COLUMNS};
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::toolbox::AI_COMMANDS_OFF_ENQUEUE_MESSAGE;

/// A dry run still Running this long after it was asked for will not answer (the server that
/// asked went away): it reads as Failed, and may be asked again (`CLOUD_DRY_RUN_STALE_AFTER_MS`).
pub const CLOUD_DRY_RUN_STALE_AFTER: Duration = Duration::minutes(5);
/// How long one change's dry run may take on the agent (`CLOUD_DRY_RUN_TIMEOUT_MS`).
pub const CLOUD_DRY_RUN_TIMEOUT_MS: i64 = 60_000;
/// How long the agent has to take it (`CLOUD_DRY_RUN_CLAIM_TIMEOUT_MS`).
const CLOUD_DRY_RUN_CLAIM_TIMEOUT_SECONDS: i64 = 60;
/// The longest dry-run summary kept on a plan (`MAX_DRY_RUN_SUMMARY_CHARS`).
pub const MAX_DRY_RUN_SUMMARY_CHARS: usize = 1500;
/// The most dry runs of proposed fixes a project's infrastructure runs in an hour
/// (`MAX_AI_DRY_RUN_RESOURCE_COMMAND_JOBS_PER_PROJECT_PER_HOUR`).
pub const MAX_DRY_RUNS_PER_PROJECT_PER_HOUR: i64 = 60;
/// The step id a dry run's job carries, before the change's place in its plan
/// (`DRY_RUN_COMMAND_STEP_ID_PREFIX`): the fixes' own brake leaves these out.
pub const DRY_RUN_STEP_ID_PREFIX: &str = "ai-dry-run-";

/// The agent's first sentence of a dry run's answer ("Dry run: nothing was changed. <change>
/// would run, replacing count 2." or "... would be refused: <why>"). The card says the first part
/// itself, in the reader's language.
const DRY_RUN_LEAD: &str = "Dry run: nothing was changed.";
const WOULD_BE_REFUSED: &str = " would be refused: ";
/// What an agent older than dry runs says (its catalog knows no "dry-run").
const OLD_AGENT_REFUSAL: &str = "\"dry-run\" is not a cloud operation";
/// What the card says of such an agent (`OLD_AGENT_DRY_RUN_SUMMARY`).
pub const OLD_AGENT_DRY_RUN_SUMMARY: &str = "This Cloud AI agent is older than dry runs, so it cannot check a change before it is approved. Start it again on the release this OneUptime runs (Change, on the account's AI agent page) to see what each fix would do before you approve it.";

stored_names! {
    /// How a change's dry run stands (`AiRemediationDryRunStatus`).
    pub enum DryRunStatus {
        /// OneUptime asked the agent; the answer is on its way.
        Running = "Running",
        /// The agent found nothing that would stop the change.
        WouldRun = "WouldRun",
        /// Something would stop it; the summary says what.
        WouldBeRefused = "WouldBeRefused",
        /// The dry run could not answer.
        Failed = "Failed",
    }
}

/// What asking for a dry run did before it answered (`CloudDryRunStart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// Each change is marked as being checked; the answers come in the background.
    Started {
        /// How many changes are checked.
        changes: usize,
    },
    /// The plan proposes no cloud change a dry run can check.
    NothingToCheck,
    /// It no longer waits for approval (approved, dismissed, gone).
    NotAwaitingApproval,
    /// A dry run of it is on its way already.
    Busy,
}

/// The cloud a kind of resource is, if it is one (`getCloudCatalogProvider`).
fn cloud_of(kind: AiResourceType) -> Option<CloudProvider> {
    match kind {
        AiResourceType::AwsAccount => Some(CloudProvider::Aws),
        AiResourceType::AzureSubscription => Some(CloudProvider::Azure),
        AiResourceType::GoogleCloudProject => Some(CloudProvider::Gcp),
        _ => None,
    }
}

/// The dry run of a cloud change - `cloud dry-run <change>`, the change's canonical argv after
/// "dry-run" - or none when `command` is no change of this cloud the catalog reads: a read,
/// whoami, a dry run already, or not a cloud command at all (`getCloudDryRunCommandText`).
pub fn dry_run_command_text(kind: AiResourceType, command: &str) -> Option<String> {
    let cloud = cloud_of(kind)?;
    let argv = ou_resource_policy::tokenize_resource_command(command).ok()?;
    let parsed = parse_cloud_command(cloud, &argv).ok()?;
    if parsed.dry_run_of.is_some() || !is_cloud_change_operation(parsed.operation) {
        return None;
    }
    let mut words = vec![
        CLOUD_PROGRAM.to_string(),
        CLOUD_DRY_RUN_OPERATION_NAME.to_string(),
    ];
    words.extend(parsed.canonical_args);
    Some(ou_resource_policy::render_resource_display_command(&words))
}

/// Whether `command` is a dry run of one change of the cloud `kind` is (`readCloudDryRunChange`).
fn is_dry_run_of_a_change(kind: AiResourceType, command: &str) -> bool {
    let Some(cloud) = cloud_of(kind) else {
        return false;
    };
    ou_resource_policy::tokenize_resource_command(command)
        .ok()
        .and_then(|argv| parse_cloud_command(cloud, &argv).ok())
        .is_some_and(|parsed| parsed.dry_run_of.is_some())
}

/// Whether `text` is an id, written as ids are (`ObjectID.isValidUUID`).
fn is_uuid(text: &str) -> bool {
    Uuid::try_parse(text.trim())
        .is_ok_and(|id| id.hyphenated().to_string() == text.trim().to_ascii_lowercase())
}

/// The commands of `plan` a dry run checks: cloud changes that have not run
/// (`getCloudChangesToDryRun`).
pub fn changes_to_dry_run(plan: &CommandPlan) -> Vec<&PlanCommand> {
    plan.commands
        .iter()
        .filter(|command| {
            command.step_type == CommandStepType::ResourceCommand
                && command
                    .resource_type
                    .is_some_and(|kind| cloud_of(kind).is_some())
                && command.resource_id.as_deref().is_some_and(is_uuid)
                && command.resource_command_tier != Some(CommandTier::Read)
                && command.execution.is_none()
                && command
                    .resource_type
                    .and_then(|kind| dry_run_command_text(kind, &command.command))
                    .is_some()
        })
        .take(MAX_PLAN_COMMANDS)
        .collect()
}

/// A stored dry run's status as it reads at `now`: Running past [`CLOUD_DRY_RUN_STALE_AFTER`] is
/// Failed, it will not answer (`getEffectiveDryRunStatus`).
pub fn effective_status(dry_run: &Value, now: DateTime<Utc>) -> Option<DryRunStatus> {
    let status = DryRunStatus::from_value(dry_run.get("status")?.as_str()?)?;
    if status != DryRunStatus::Running {
        return Some(status);
    }
    let asked_at = dry_run
        .get("checkedAt")
        .and_then(Value::as_str)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok());
    Some(match asked_at {
        Some(at) if now.signed_duration_since(at) > CLOUD_DRY_RUN_STALE_AFTER => {
            DryRunStatus::Failed
        }
        _ => DryRunStatus::Running,
    })
}

/// Whether a dry run of one of the plan's changes is on its way at `now`
/// (`isCloudDryRunInFlight`).
pub fn is_in_flight(plan: &CommandPlan, now: DateTime<Utc>) -> bool {
    changes_to_dry_run(plan).iter().any(|command| {
        command
            .dry_run
            .as_ref()
            .and_then(|dry_run| effective_status(dry_run, now))
            == Some(DryRunStatus::Running)
    })
}

/// `text`, trimmed and held to [`MAX_DRY_RUN_SUMMARY_CHARS`], cut at a line where one fits
/// (`capSummary`).
fn cap_summary(text: &str) -> String {
    let trimmed = js::trim(text);
    if js::length(trimmed) <= MAX_DRY_RUN_SUMMARY_CHARS {
        return trimmed.to_string();
    }
    let head = js::slice(trimmed, MAX_DRY_RUN_SUMMARY_CHARS - 1);
    let kept = match head.rfind('\n') {
        Some(at) if at > 0 => &head[..at],
        _ => head,
    };
    format!("{kept}…")
}

/// A would-run answer without its replaced-value line (`withoutReplacedValueLine`).
fn without_replaced_value_line(text: &str) -> &str {
    if !text.starts_with("oneuptime-replaced-value: ") {
        return text;
    }
    text.split_once('\n').map_or("", |(_, rest)| rest)
}

/// The lines after the agent's first sentence, when it is the dry run's lead
/// (`withoutLeadSentence`).
fn without_lead_sentence(text: &str) -> &str {
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    if first.starts_with(DRY_RUN_LEAD) {
        rest
    } else {
        text
    }
}

/// Why a change would be refused, as the agent's first sentence says it (`refusalReason`).
fn refusal_reason(text: &str) -> String {
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    let Some(at) = first.find(WOULD_BE_REFUSED) else {
        return text.to_string();
    };
    if !first.starts_with(DRY_RUN_LEAD) {
        return text.to_string();
    }
    let reason = &first[at + WOULD_BE_REFUSED.len()..];
    if rest.is_empty() {
        reason.to_string()
    } else {
        format!("{reason}\n{rest}")
    }
}

/// A dry run that could not answer, saying why.
fn failed(checked_at: DateTime<Utc>, why: &str) -> Value {
    json!({
        "status": DryRunStatus::Failed.as_str(),
        "checkedAt": iso_time(checked_at),
        "summary": cap_summary(why),
    })
}

/// A finished dry-run job, as its answer is read (`ResourceCommandJobOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answer {
    /// The job.
    pub job_id: Uuid,
    /// Whether it succeeded.
    pub succeeded: bool,
    /// What the agent printed, with no secret in it.
    pub output: String,
    /// Why it failed.
    pub error_message: Option<String>,
}

impl Answer {
    /// The answer `job` holds.
    fn of(job: &AgentJob) -> Self {
        Self {
            job_id: job.id,
            succeeded: job.succeeded(),
            output: ToolResultSerializer::redact_and_omit_embedded_data(
                job.output.as_deref().unwrap_or_default(),
                RedactionOptions::default(),
            )
            .text,
            error_message: job.error_message.clone(),
        }
    }
}

/// One finished dry-run job, read into what the card shows (`readCloudDryRunOutcome`): the
/// verdict the agent's first line gives, what would be replaced, and the agent's own sentences.
/// A job that failed, or answered without a verdict, is a dry run that could not answer.
pub fn read_outcome(job: &Answer, checked_at: DateTime<Utc>) -> Value {
    let output = &job.output;
    let verdict = job
        .succeeded
        .then(|| read_cloud_dry_run_verdict(output))
        .flatten();
    let job_id = job.job_id.to_string();
    match verdict {
        Some(CloudDryRunVerdict::WouldRun) => {
            let rest = without_cloud_dry_run_verdict(output);
            let replaced = read_cloud_replaced_value(rest);
            let mut dry_run = json!({
                "status": DryRunStatus::WouldRun.as_str(),
                "checkedAt": iso_time(checked_at),
                "summary": cap_summary(without_lead_sentence(without_replaced_value_line(rest))),
                "runnerJobId": job_id,
            });
            if let (Some(fields), false) = (dry_run.as_object_mut(), replaced.is_empty()) {
                fields.insert("replaced".to_string(), json!(replaced));
            }
            dry_run
        }
        Some(CloudDryRunVerdict::WouldBeRefused) => json!({
            "status": DryRunStatus::WouldBeRefused.as_str(),
            "checkedAt": iso_time(checked_at),
            "summary": cap_summary(&refusal_reason(without_cloud_dry_run_verdict(output))),
            "runnerJobId": job_id,
        }),
        None => {
            let message = if job.succeeded {
                "The Cloud AI agent answered without a dry run's verdict. Run the agent image version that matches your OneUptime server.".to_string()
            } else {
                job.error_message
                    .clone()
                    .filter(|message| !message.is_empty())
                    .unwrap_or_else(|| "The dry run did not finish.".to_string())
            };
            let mut dry_run = failed(
                checked_at,
                if message.contains(OLD_AGENT_REFUSAL) {
                    OLD_AGENT_DRY_RUN_SUMMARY
                } else {
                    &message
                },
            );
            if let Some(fields) = dry_run.as_object_mut() {
                fields.insert("runnerJobId".to_string(), json!(job_id));
            }
            dry_run
        }
    }
}

/// A fix that waits for approval, and its plan, held by `connection`'s transaction; none when it
/// no longer waits, is no plan of commands, or keeps no plan this server can act on.
async fn hold_waiting(
    connection: &mut PgConnection,
    id: Uuid,
) -> Result<Option<(Suggestion, CommandPlan)>, sqlx::Error> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {COLUMNS}, s."status" AS "fixStatus"
           FROM "AutoRemediationSuggestion" s
           WHERE s."_id" = $1 AND s."deletedAt" IS NULL
           FOR UPDATE"#
    )))
    .bind(id)
    .fetch_optional(connection)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let status: Option<String> = row.try_get("fixStatus")?;
    let fix = Suggestion::of_row(&row)?;
    if status.as_deref() != Some(SuggestionStatus::Suggested.as_str())
        || fix.suggestion_type != SuggestionType::CommandPlan
    {
        return Ok(None);
    }
    Ok(CommandPlan::parse(fix.command_plan.as_ref()).map(|plan| (fix, plan)))
}

/// A change as its answer finds it on the plan: same place, same command, not run.
fn is_the_change(step: &PlanCommand, change: &PlanCommand) -> bool {
    step.sequence == change.sequence && step.command == change.command && step.execution.is_none()
}

/// What marking a fix's changes found.
enum Marked {
    /// Each change is marked as being checked.
    Marked(Box<Suggestion>, Vec<PlanCommand>),
    /// Nothing to mark, or no longer the time to: what to answer.
    Answer(Start),
}

/// Under the fix's row lock: every cloud change of a fix that still waits for approval marked as
/// being checked, in one write, before any is - unless a dry run of it is on its way already.
async fn mark(pool: &PgPool, id: Uuid, now: DateTime<Utc>) -> Result<Marked, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let Some((fix, mut plan)) = hold_waiting(&mut transaction, id).await? else {
        return Ok(Marked::Answer(Start::NotAwaitingApproval));
    };
    let changes: Vec<PlanCommand> = changes_to_dry_run(&plan).into_iter().cloned().collect();
    if changes.is_empty() {
        return Ok(Marked::Answer(Start::NothingToCheck));
    }
    if is_in_flight(&plan, now) {
        return Ok(Marked::Answer(Start::Busy));
    }
    let asked = json!({
        "status": DryRunStatus::Running.as_str(),
        "checkedAt": iso_time(now),
    });
    for step in &mut plan.commands {
        if changes.iter().any(|change| is_the_change(step, change)) {
            step.dry_run = Some(asked.clone());
        }
    }
    stored_plan::write(&mut transaction, id, &plan).await?;
    transaction.commit().await?;
    Ok(Marked::Marked(Box::new(fix), changes))
}

/// Writes `dry_run` on `change` of the fix `id`, as its plan stands now and while it still waits
/// for approval: whether it still did.
async fn write_dry_run(
    pool: &PgPool,
    id: Uuid,
    change: &PlanCommand,
    dry_run: Value,
) -> Result<bool, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let Some((_, mut plan)) = hold_waiting(&mut transaction, id).await? else {
        return Ok(false);
    };
    for step in &mut plan.commands {
        if is_the_change(step, change) {
            step.dry_run = Some(dry_run.clone());
        }
    }
    stored_plan::write(&mut transaction, id, &plan).await?;
    transaction.commit().await?;
    Ok(true)
}

/// `reason` as a sentence of its own.
fn sentence(reason: &str) -> String {
    let reason = command_access::without_closing_full_stop(reason);
    let mut letters = reason.chars();
    match letters.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), letters.as_str()),
        None => String::new(),
    }
}

/// Hands the dry run `text` of `change` to the agent its plan names, as a job of `fix`, held as
/// Node's enqueue chokepoint holds a fix's dry run (`enqueueAiResourceCommand`): it reads and
/// checks one change, Enable AI and the account's AI fixes are on, the agent is the plan's and
/// connected, and the project's dry runs of the last hour are under their brake. The job, or why
/// it was not sent.
async fn hand_over(
    pool: &PgPool,
    fix: &Suggestion,
    change: &PlanCommand,
    kind: AiResourceType,
    text: &str,
    now: DateTime<Utc>,
) -> Result<Uuid, String> {
    let failure = |error: sqlx::Error| {
        tracing::error!(suggestion_id = %fix.id, %error, "a fix's dry run could not be sent");
        "The dry run could not be sent to the Cloud AI agent. Try again in a moment.".to_string()
    };
    let policy_kind = ou_resource_policy::AiResourceType::from_wire_name(kind.as_str())
        .ok_or_else(|| {
            format!(
                "A resource command needs a resource type; \"{}\" is not one.",
                kind.as_str()
            )
        })?;
    let policy = ou_resource_policy::evaluate_command(policy_kind, text);
    if policy.tier == ou_resource_policy::ResourceCommandTier::Denied {
        return Err(format!(
            "Denied by the {} command policy: {}.",
            kind.noun(),
            command_access::without_closing_full_stop(&policy.reason)
        ));
    }
    if policy.tier != ou_resource_policy::ResourceCommandTier::Read
        || !is_dry_run_of_a_change(kind, &policy.display_command)
    {
        return Err(format!(
            "A fix's dry run checks one change and changes nothing; \"{}\" is not a dry run of a change.",
            policy.display_command
        ));
    }
    if let Some(reason) = command_access::refusal(pool, fix, change, text, Purpose::Fix).await {
        return Err(if reason.contains("AI is disabled for this project") {
            AI_COMMANDS_OFF_ENQUEUE_MESSAGE.to_string()
        } else {
            sentence(&reason)
        });
    }
    let dry_runs_in_the_last_hour: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "RunnerJob"
           WHERE "projectId" = $1 AND "origin" = 'AiRemediation' AND "stepType" = 'ResourceCommand'
             AND "createdAt" > $2 AND "stepId" LIKE 'ai-dry-run-%' AND "deletedAt" IS NULL"#,
    )
    .bind(fix.project_id)
    .bind(now - Duration::hours(1))
    .fetch_one(pool)
    .await
    .map_err(failure)?;
    if dry_runs_in_the_last_hour >= MAX_DRY_RUNS_PER_PROJECT_PER_HOUR {
        return Err(format!("This project has run {dry_runs_in_the_last_hour} dry runs of proposed fixes on its infrastructure in the last hour, which is its limit ({MAX_DRY_RUNS_PER_PROJECT_PER_HOUR}). No further dry runs can run this hour; the fixes themselves are not held back."));
    }
    let (Ok(agent), Some(resource)) = (
        Uuid::parse_str(&change.runner_id),
        change
            .resource_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok()),
    ) else {
        return Err("The change names no agent or no account to check it on.".to_string());
    };
    let identifier: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT COALESCE(NULLIF("resourceIdentifier", ''), posture ->> 'resourceIdentifier')
           FROM "ResourceAiAgent"
           WHERE "_id" = $1 AND "projectId" = $2 AND "resourceId" = $3 AND "resourceType" = $4
             AND "deletedAt" IS NULL"#,
    )
    .bind(agent)
    .bind(fix.project_id)
    .bind(resource)
    .bind(kind.as_str())
    .fetch_optional(pool)
    .await
    .map_err(failure)?;
    let identifier = identifier
        .flatten()
        .filter(|identifier| !identifier.trim().is_empty())
        .ok_or_else(|| {
            format!(
                "The {} has not reported which {} it serves, so this dry run was not sent. Wait for its next report (within a minute), or reset the agent on the account's AI agent page.",
                kind.agent_display_name(),
                kind.noun()
            )
        })?;
    let job = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RunnerJob" ("_id", "createdAt", "updatedAt", "version", "projectId",
               "stepId", "runsOnGlobalRunner", "status", "stepType", "origin", "script",
               "payload", "timeoutInMs", "claimDeadlineAt", "autoRemediationSuggestionId",
               "resourceType", "resourceId", "targetResourceAiAgentId")
           VALUES ($1, $2, $2, 1, $3, $4, FALSE, 'Pending', 'ResourceCommand', 'AiRemediation', '',
                   $5, $6, $7, $8, $9, $10, $11)"#,
    )
    .bind(job)
    .bind(now)
    .bind(fix.project_id)
    .bind(format!("{DRY_RUN_STEP_ID_PREFIX}{}", change.sequence))
    .bind(json!({
        "resourceType": kind.as_str(),
        "resourceId": resource.to_string(),
        "resourceIdentifier": identifier,
        "program": policy.program,
        "args": policy.args,
        "displayCommand": policy.display_command,
        "tier": policy.tier.as_str(),
    }))
    .bind(i32::try_from(change.timeout_in_ms.min(CLOUD_DRY_RUN_TIMEOUT_MS)).unwrap_or(60_000))
    .bind(now + Duration::seconds(CLOUD_DRY_RUN_CLAIM_TIMEOUT_SECONDS))
    .bind(fix.id)
    .bind(kind.as_str())
    .bind(resource)
    .bind(agent)
    .execute(pool)
    .await
    .map_err(failure)?;
    Ok(job)
}

/// One change's dry run, through its agent: what the card shows of it.
async fn dry_run_one(pool: &PgPool, fix: &Suggestion, change: &PlanCommand) -> Value {
    let checked_at = Utc::now();
    let (Some(kind), Some(text)) = (
        change.resource_type,
        change
            .resource_type
            .and_then(|kind| dry_run_command_text(kind, &change.command)),
    ) else {
        return failed(checked_at, "This change cannot be dry-run.");
    };
    let job = match hand_over(pool, fix, change, kind, &text, checked_at).await {
        Ok(job) => job,
        Err(why) => return failed(checked_at, &why),
    };
    // Waited for as the change would be, within a dry run's time.
    let mut waited_as = change.clone();
    waited_as.timeout_in_ms = change.timeout_in_ms.min(CLOUD_DRY_RUN_TIMEOUT_MS);
    match agent_job::wait_until_ended(pool, job, &waited_as).await {
        Ok(answer) => read_outcome(&Answer::of(&answer), checked_at),
        Err(error) => {
            tracing::error!(suggestion_id = %fix.id, %error, "a fix's dry run could not be read");
            failed(checked_at, "The dry run did not finish.")
        }
    }
}

/// Each marked change dry-run in turn, its answer written onto its step as it comes, while the
/// fix still waits for approval: how many were answered.
async fn check(pool: &PgPool, fix: &Suggestion, changes: &[PlanCommand]) -> usize {
    let mut checked = 0;
    for change in changes {
        let dry_run = dry_run_one(pool, fix, change).await;
        match write_dry_run(pool, fix.id, change, dry_run).await {
            Ok(true) => checked += 1,
            // Approved or dismissed meanwhile: what is left is not asked.
            Ok(false) => break,
            Err(error) => {
                tracing::error!(suggestion_id = %fix.id, %error, "a fix's dry run could not be written");
                break;
            }
        }
    }
    checked
}

/// A dry run a person asked for (Dry run again, `CloudChangeDryRun.startDryRun`): it answers once
/// every change is marked as being checked, so the card's read right after already shows the dry
/// run on its way and polls until the answers land. The dry runs themselves go on in the
/// background.
pub async fn start(pool: &PgPool, id: Uuid) -> Result<Start, sqlx::Error> {
    match mark(pool, id, Utc::now()).await? {
        Marked::Answer(answer) => Ok(answer),
        Marked::Marked(fix, changes) => {
            let count = changes.len();
            let pool = pool.clone();
            ou_runtime::requests::spawn(async move {
                check(&pool, &fix, &changes).await;
            });
            Ok(Start::Started { changes: count })
        }
    }
}

/// Once a fix is proposed for approval: its cloud changes dry-run in the background, if it has
/// any (`CloudChangeDryRun.startForProposedPlan`). Never waits.
pub fn start_for_proposed_plan(pool: &PgPool, id: Uuid, plan: Option<&CommandPlan>) {
    if plan.is_none_or(|plan| changes_to_dry_run(plan).is_empty()) {
        return;
    }
    let pool = pool.clone();
    ou_runtime::requests::spawn(async move {
        match mark(&pool, id, Utc::now()).await {
            Ok(Marked::Marked(fix, changes)) => {
                check(&pool, &fix, &changes).await;
            }
            Ok(Marked::Answer(_)) => {}
            Err(error) => {
                tracing::error!(suggestion_id = %id, %error, "the dry run of a proposed fix failed");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const ECS_SERVICE: &str = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";

    fn cloud_change(sequence: i64, command: &str, extra: Value) -> Value {
        let mut change = json!({
            "sequence": sequence,
            "stepType": "ResourceCommand",
            "runnerId": "8f2c1f6a-0000-4000-8000-000000000001",
            "resourceType": "AwsAccount",
            "resourceId": "8f2c1f6a-0000-4000-8000-000000000002",
            "resourceCommandTier": "SafeWrite",
            "command": command,
            "policyVerdict": "RequiresApproval",
        });
        if let (Some(change), Some(extra)) = (change.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                change.insert(key.clone(), value.clone());
            }
        }
        change
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn plan(commands: Value) -> Result<CommandPlan, String> {
        CommandPlan::parse(Some(&json!({ "commands": commands })))
            .ok_or_else(|| "not a plan".to_string())
    }

    #[test]
    fn a_dry_run_checks_a_cloud_change_that_has_not_run() -> TestResult {
        let scale = format!("cloud scale-out {ECS_SERVICE} --count 4");
        assert_eq!(
            dry_run_command_text(AiResourceType::AwsAccount, &scale).as_deref(),
            Some(format!("cloud dry-run scale-out {ECS_SERVICE} --count 4").as_str())
        );
        let describe = format!("cloud describe {ECS_SERVICE}");
        assert_eq!(
            dry_run_command_text(AiResourceType::AwsAccount, &describe),
            None
        );
        assert_eq!(
            dry_run_command_text(AiResourceType::DockerHost, "docker restart web"),
            None
        );
        let plan = plan(json!([
            cloud_change(1, &scale, json!({})),
            cloud_change(2, &describe, json!({"resourceCommandTier": "Read"})),
            cloud_change(3, &scale, json!({"execution": {"status": "Succeeded"}})),
            {"sequence": 4, "stepType": "Bash", "runnerId": "8f2c1f6a-0000-4000-8000-000000000003",
             "command": "systemctl restart nginx", "policyVerdict": "RequiresApproval"},
        ]))?;
        let changes = changes_to_dry_run(&plan);
        assert_eq!(
            changes
                .iter()
                .map(|change| change.sequence)
                .collect::<Vec<_>>(),
            vec![1]
        );
        assert!(!is_in_flight(&plan, Utc::now()));
        Ok(())
    }

    #[test]
    fn a_dry_run_on_its_way_is_one_asked_for_less_than_five_minutes_ago() -> TestResult {
        let now = Utc::now();
        let scale = format!("cloud scale-out {ECS_SERVICE} --count 4");
        let asked = |at: DateTime<Utc>| {
            plan(json!([cloud_change(
                1,
                &scale,
                json!({"dryRun": {"status": "Running", "checkedAt": iso_time(at)}})
            )]))
        };
        assert!(is_in_flight(&asked(now - Duration::minutes(1))?, now));
        assert!(!is_in_flight(&asked(now - Duration::minutes(6))?, now));
        Ok(())
    }

    fn job(status: &str, output: &str, error: Option<&str>) -> Answer {
        Answer {
            job_id: Uuid::nil(),
            succeeded: status == "Succeeded",
            output: output.to_string(),
            error_message: error.map(str::to_string),
        }
    }

    #[test]
    fn an_answer_reads_as_the_card_shows_it() {
        let at = Utc::now();
        let would_run = read_outcome(
            &job(
                "Succeeded",
                "oneuptime-dry-run: {\"verdict\":\"would-run\"}\noneuptime-replaced-value: {\"count\":\"2\"}\nDry run: nothing was changed. scale-out would run, replacing count 2.\nCall: ecs:UpdateService\nUndo: cloud scale-in --count 2",
                None,
            ),
            at,
        );
        assert_eq!(would_run["status"], "WouldRun");
        assert_eq!(would_run["replaced"], json!({"count": "2"}));
        assert_eq!(
            would_run["summary"],
            "Call: ecs:UpdateService\nUndo: cloud scale-in --count 2"
        );
        let refused = read_outcome(
            &job(
                "Succeeded",
                "oneuptime-dry-run: {\"verdict\":\"would-be-refused\"}\nDry run: nothing was changed. scale-out would be refused: the service is draining.\nTry later.",
                None,
            ),
            at,
        );
        assert_eq!(refused["status"], "WouldBeRefused");
        assert_eq!(refused["summary"], "the service is draining.\nTry later.");
        let old_agent = read_outcome(
            &job("Failed", "", Some("\"dry-run\" is not a cloud operation")),
            at,
        );
        assert_eq!(old_agent["status"], "Failed");
        assert_eq!(old_agent["summary"], OLD_AGENT_DRY_RUN_SUMMARY);
        let no_verdict = read_outcome(&job("Succeeded", "scaled", None), at);
        assert_eq!(no_verdict["status"], "Failed");
        let silent = read_outcome(&job("TimedOut", "", None), at);
        assert_eq!(silent["summary"], "The dry run did not finish.");
        let long = cap_summary(&format!("{}\n{}", "a".repeat(1000), "b".repeat(1000)));
        assert_eq!(long, format!("{}…", "a".repeat(1000)));
    }
}

#[cfg(test)]
#[path = "cloud_dry_run_tests.rs"]
mod coverage_tests;
