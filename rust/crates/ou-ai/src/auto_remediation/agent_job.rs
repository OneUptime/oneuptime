//! A command of a fix as the job its agent runs: handed over, waited for, and read back (what a
//! fix's commands use of Node's `RunnerJobService`, `KubectlJobRunner` and
//! `ResourceCommandJobRunner`).
//!
//! A kubectl command is for its cluster's Kubernetes AI agent or the Runner in the cluster, a
//! resource's command for that resource's agent, and a shell command for one of the project's
//! Runners: always the one the plan names, so an agent that was replaced is never handed a
//! command composed for its predecessor.

use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_model_hooks::js;
use ou_model_hooks::resource_ai_access::last_command::{self, CommandPlace, EndedCommand};
use ou_resource_policy::shell;
use ou_runtime::job_places::WaitsOutside;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use super::cloud_targets::{check_change, ChangeCheck};
use super::cluster_executor;
use super::command_plan::{CommandRun, CommandRunStatus, CommandStepType, PlanCommand};
use super::iso_time;
use super::suggestion::Suggestion;
use crate::agent_command::Place;
use crate::command_switches::{self, Switch};
use crate::judged_command::JudgedCommand;
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::run_shared::{CommandTime, CLAIM_WINDOW_MS};
use crate::toolbox::AI_COMMANDS_OFF_ENQUEUE_MESSAGE;

/// How long an agent has to take a job.
const CLAIM_TIMEOUT_SECONDS: i64 = CLAIM_WINDOW_MS / 1_000;
/// What a job is given beyond its agent's time to take it and its command's to run.
const WAIT_SLACK_SECONDS: i64 = 5;
/// How long a read of an object may take.
const READ_TIMEOUT_MS: i32 = 30_000;
/// How often a job that is waited for is looked at.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// The most commands a project's fixes run in an hour on a lane: shell commands and kubectl
/// together, and resources' apart.
const MAX_COMMANDS_PER_HOUR: i64 = 30;
/// The most of what a command printed that its plan keeps.
const MAX_STORED_OUTPUT_CHARS: usize = 6000;
/// How an agent begins to say that a command it had started did not come to its end: its time
/// was up, or a signal ended it.
const KILLED_PREFIX: &str = "Killed (";
/// What is said of a command on another host.
pub(super) const REMOVED_SSH_COMMAND_MESSAGE: &str = "OneUptime AI no longer runs SSH commands: they reached a host with a runbook credential, and runbook credentials were removed.";

/// Why a command was not handed to its agent.
#[derive(Debug, thiserror::Error)]
pub enum HandOverError {
    /// It may not run: why, in a sentence.
    #[error("{0}")]
    Refused(String),
    /// The database did not answer.
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

fn refused(reason: impl Into<String>) -> HandOverError {
    HandOverError::Refused(reason.into())
}

/// A job of a fix's command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentJob {
    /// Its id.
    pub id: Uuid,
    /// How it stands (`RunnerJobStatus`).
    pub status: String,
    /// What the command printed.
    pub output: Option<String>,
    /// What it exited with.
    pub exit_code: Option<i32>,
    /// Why it failed.
    pub error_message: Option<String>,
    /// Whether an agent took it.
    pub was_taken: bool,
    pub(super) claim_deadline_at: Option<DateTime<Utc>>,
    pub(super) lease_expires_at: Option<DateTime<Utc>>,
}

/// Whether the command of an ended job ran (`KubectlRunState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ran {
    /// It ran, and said how it ended: it exited, or it succeeded.
    ToItsEnd,
    /// It started, and was stopped before its end.
    InPart,
    /// It certainly never started.
    Never,
    /// An agent took it, and nothing came back.
    Unknown,
}

const COLUMNS: &str = r#""_id", "status", "output", "exitCode", "errorMessage", "claimDeadlineAt",
    "leaseExpiresAt",
    ("claimedAt" IS NOT NULL OR "startedAt" IS NOT NULL OR "assignedAgentId" IS NOT NULL) AS "wasTaken""#;

impl AgentJob {
    /// One that ended as `status` says, for a test: what it exited with, what it printed, and
    /// why it failed. An agent took it.
    #[cfg(test)]
    pub(crate) fn ended(
        status: &str,
        exit_code: Option<i32>,
        output: &str,
        why: Option<&str>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            status: status.to_string(),
            output: Some(output.to_string()),
            exit_code,
            error_message: why.map(str::to_string),
            was_taken: true,
            claim_deadline_at: None,
            lease_expires_at: None,
        }
    }

    fn of_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            status: row.try_get("status")?,
            output: row.try_get("output")?,
            exit_code: row.try_get("exitCode")?,
            error_message: row.try_get("errorMessage")?,
            was_taken: row.try_get("wasTaken")?,
            claim_deadline_at: row.try_get("claimDeadlineAt")?,
            lease_expires_at: row.try_get("leaseExpiresAt")?,
        })
    }

    /// The job `id`, if it is there.
    pub async fn read(pool: &PgPool, id: Uuid) -> Result<Option<Self>, sqlx::Error> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {COLUMNS} FROM "RunnerJob" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(id)
        .fetch_optional(pool)
        .await?;
        row.as_ref().map(Self::of_row).transpose()
    }

    /// The job a command was handed over as: the one its run names, else the last of `step` for
    /// `fix`.
    pub async fn of_run(
        pool: &PgPool,
        fix: &Suggestion,
        run: &CommandRun,
        step: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        if let Some(id) = &run.runner_job_id {
            return match Uuid::parse_str(id) {
                Ok(id) => Self::read(pool, id).await,
                Err(_) => Ok(None),
            };
        }
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {COLUMNS} FROM "RunnerJob"
               WHERE "projectId" = $1 AND "autoRemediationSuggestionId" = $2
                 AND "origin" = 'AiRemediation' AND "stepId" = $3 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT 1"#
        )))
        .bind(fix.project_id)
        .bind(fix.id)
        .bind(step)
        .fetch_optional(pool)
        .await?;
        row.as_ref().map(Self::of_row).transpose()
    }

    /// Whether it ended.
    pub fn has_ended(&self) -> bool {
        matches!(
            self.status.as_str(),
            "Succeeded" | "Failed" | "TimedOut" | "Cancelled"
        )
    }

    /// Whether its command succeeded.
    pub fn succeeded(&self) -> bool {
        self.status == "Succeeded"
    }

    /// Whether its command ran: never said to have not when it may have (`getRunStateOfJobRow`).
    pub fn ran(&self) -> Ran {
        let printed = self
            .output
            .as_deref()
            .is_some_and(|output| !output.trim().is_empty());
        let was_stopped = self
            .error_message
            .as_deref()
            .is_some_and(|message| message.starts_with(KILLED_PREFIX));
        match self.status.as_str() {
            _ if !self.has_ended() => Ran::Unknown,
            "Succeeded" => Ran::ToItsEnd,
            _ if self.exit_code.is_some() => Ran::ToItsEnd,
            _ if printed || was_stopped => Ran::InPart,
            "TimedOut" if self.was_taken => Ran::Unknown,
            _ => Ran::Never,
        }
    }

    /// Why its command failed, as its agent said it.
    pub(crate) fn why(&self) -> String {
        self.error_message
            .as_deref()
            .map(str::trim)
            .filter(|message| !message.is_empty())
            .map_or_else(
                || format!("Command ended with status {}.", self.status),
                str::to_string,
            )
    }

    /// Records what the ended job says of the access to `place` in the project, where it started
    /// `program`: what the AI agent page there shows of the last command.
    pub(crate) async fn record_access(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        place: CommandPlace,
        program: &str,
    ) {
        let ended = EndedCommand {
            status: &self.status,
            exit_code: self.exit_code,
            output: self.output.as_deref().unwrap_or_default(),
            error_message: self.error_message.as_deref().unwrap_or_default(),
            program,
        };
        last_command::record(pool, project_id, place, &ended, &self.why()).await;
    }

    /// Writes how the job went on `run`, the run of a command or, where `is_undo`, of its undo
    /// (`settleFromJob`).
    pub fn settle(&self, run: &mut CommandRun, is_undo: bool, now: DateTime<Utc>) {
        run.status = if self.succeeded() {
            CommandRunStatus::Succeeded
        } else {
            CommandRunStatus::Failed
        };
        run.runner_job_id = Some(self.id.to_string());
        run.completed_at = Some(iso_time(now));
        run.exit_code = self.exit_code.map(i64::from);
        run.output = Some(stored_output(self.output.as_deref().unwrap_or_default()));
        run.error_message = (!self.succeeded()).then(|| {
            self.error_message.clone().unwrap_or_else(|| {
                format!(
                    "{} ended with status {}.",
                    if is_undo { "Rollback" } else { "Command" },
                    self.status
                )
            })
        });
    }
}

/// What a command printed, with no secret in it, as much of it as a plan keeps (`capOutput`).
fn stored_output(output: &str) -> String {
    let output =
        ToolResultSerializer::redact_and_omit_embedded_data(output, RedactionOptions::default())
            .text;
    if js::length(&output) <= MAX_STORED_OUTPUT_CHARS {
        return output;
    }
    format!(
        "{}\n... [output truncated]",
        js::slice(&output, MAX_STORED_OUTPUT_CHARS)
    )
}

/// Waits for the job `id` of `command`, or of its undo, to end (`pollUntilTerminal`), and records
/// what it says of the access to where it ran.
pub async fn wait_until_ended(
    pool: &PgPool,
    id: Uuid,
    command: &PlanCommand,
) -> Result<AgentJob, sqlx::Error> {
    let time = CommandTime::whole(command.timeout_in_ms);
    let ended = wait(pool, id, time, &|is_waiting, is_silent| {
        silence(command, is_waiting, is_silent)
    })
    .await?;
    if let Some(place) = place_of(command).recorded() {
        // The job knows its project, and what it started: an undo may start another program.
        let of_job: Option<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT "projectId", "payload" ->> 'program' FROM "RunnerJob" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await?;
        if let Some((project_id, program)) = of_job {
            let program = program.unwrap_or_default();
            ended.record_access(pool, project_id, place, &program).await;
        }
    }
    Ok(ended)
}

/// Where `command` runs, as what is said of it names the place.
pub(crate) fn place_of(command: &PlanCommand) -> Place {
    let id = |text: Option<&str>| id_of(text).unwrap_or_default();
    match (command.step_type, command.resource_type) {
        (CommandStepType::Kubectl, _) => Place::cluster(
            id(command.kubernetes_cluster_id.as_deref()),
            command.kubernetes_cluster_name_snapshot.clone(),
        )
        .through_a_runner(command.is_for_the_clusters_runner()),
        (CommandStepType::ResourceCommand, Some(kind)) => Place::resource(
            kind.to_policy_type(),
            id(command.resource_id.as_deref()),
            command.resource_name_snapshot.clone(),
        ),
        _ => Place::runner(
            id(Some(&command.runner_id)),
            command.runner_name_snapshot.clone(),
        ),
    }
}

/// Waits for the job `id` to end, giving up on it when no agent takes it, when the one that did
/// goes quiet, and when its `time` is over: the job then says `why`, by whether it still waited
/// for an agent and whether its agent went quiet.
pub(crate) async fn wait(
    pool: &PgPool,
    id: Uuid,
    time: CommandTime,
    why: &(dyn Fn(bool, bool) -> String + Send + Sync),
) -> Result<AgentJob, sqlx::Error> {
    let gives_up_at = Utc::now()
        + chrono::Duration::seconds(WAIT_SLACK_SECONDS)
        + chrono::Duration::milliseconds(time.claim_window_ms + time.timeout_ms);
    loop {
        let job = AgentJob::read(pool, id)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        if job.has_ended() {
            return Ok(job);
        }
        let now = Utc::now();
        let is_waiting = job.status == "Pending";
        let deadline = if is_waiting {
            job.claim_deadline_at
        } else {
            job.lease_expires_at
        };
        let is_silent = deadline.is_some_and(|at| now > at);
        if is_silent || now > gives_up_at {
            // The agent's own answer wins, if it comes first.
            sqlx::query(
                r#"UPDATE "RunnerJob"
                   SET "status" = 'TimedOut', "errorMessage" = $2, "completedAt" = now(),
                       "updatedAt" = now(), "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "status" NOT IN ('Succeeded', 'Failed', 'TimedOut', 'Cancelled')"#,
            )
            .bind(id)
            .bind(why(is_waiting, is_silent))
            .execute(pool)
            .await?;
            continue;
        }
        tokio::time::sleep(LOOK_EVERY).outside().await;
    }
}

/// Asks the agent of `cluster` the read `text`, as the step `step` of `fix`, and waits for its
/// answer: none when the cluster has no agent to ask now, OneUptime AI is off, or the cluster's
/// AI fixes are: a fix reads only what it may fix (`command_switches`).
pub async fn read_through_agent(
    pool: &PgPool,
    fix: &Suggestion,
    cluster: Uuid,
    text: &str,
    step: &str,
) -> Result<Option<AgentJob>, sqlx::Error> {
    let read = JudgedCommand::of_kubectl(text).and_then(|read| read.that_only_reads("the cluster"));
    let Ok(read) = read else {
        return Ok(None);
    };
    if command_switches::check_cluster(pool, fix.project_id, cluster, Switch::Fixes)
        .await
        .is_err()
    {
        return Ok(None);
    }
    let Some(target) = cluster_executor::of_cluster(pool, fix.project_id, cluster).await? else {
        return Ok(None);
    };
    let Ok(executor) = target.ready() else {
        return Ok(None);
    };
    let payload = read.into_payload(json!({
        "clusterId": cluster,
        "clusterIdentifier": target.identifier,
    }));
    let job: Option<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "RunnerJob" ("version", "projectId", "stepId", "runsOnGlobalRunner",
               "status", "stepType", "origin", "script", "payload", "timeoutInMs",
               "claimDeadlineAt", "aiRunId", "autoRemediationSuggestionId",
               "kubernetesClusterId", "targetKubernetesAiAgentId", "targetAgentId",
               "createdByActorType")
           SELECT 1, p."_id", $3, FALSE, 'Pending', 'Kubectl', 'AiInvestigation', $4, $5, $6,
                  now() + make_interval(secs => $7), $8, $9, $1, $10, $11, 'System'
           FROM "Project" p
           WHERE p."_id" = $2 AND p."deletedAt" IS NULL AND COALESCE(p."enableAi", TRUE)
           RETURNING "_id""#,
    )
    .bind(cluster)
    .bind(fix.project_id)
    .bind(step)
    .bind(text)
    .bind(payload)
    .bind(READ_TIMEOUT_MS)
    .bind(CLAIM_TIMEOUT_SECONDS as f64)
    .bind(fix.ai_run_id)
    .bind(fix.id)
    .bind((!executor.is_legacy_runner).then_some(executor.id))
    .bind(executor.is_legacy_runner.then_some(executor.id))
    .fetch_optional(pool)
    .await?;
    let Some(job) = job else {
        return Ok(None);
    };
    let wake_scope = if executor.is_legacy_runner {
        format!("runner:{}", executor.id)
    } else {
        format!("k8s-agent:{}", executor.id)
    };
    let _ = sqlx::query("SELECT pg_notify('ou_runner_job_pending', $1)")
        .bind(wake_scope)
        .execute(pool)
        .await;
    let time = CommandTime::whole(i64::from(READ_TIMEOUT_MS));
    let answer = wait(pool, job, time, &|_, _| {
        let agent = target.place().agent();
        format!("The cluster's {agent} did not answer this read in time.")
    })
    .await?;
    let place = CommandPlace::Cluster(cluster);
    answer
        .record_access(pool, fix.project_id, place, "kubectl")
        .await;
    Ok(Some(answer))
}

/// What is said of a job nothing more is heard of (`describeRunnerJobTimeout`).
fn silence(command: &PlanCommand, is_waiting: bool, is_silent: bool) -> String {
    let (who, what, place) = match command.step_type {
        CommandStepType::Kubectl => (
            format!("The cluster's {}", place_of(command).agent()),
            "this kubectl command",
            "cluster",
        ),
        CommandStepType::ResourceCommand => {
            let kind = command.resource_type;
            (
                format!(
                    "The {}",
                    kind.map_or("resource's AI agent", |kind| kind.agent_display_name())
                ),
                "the command",
                kind.map_or("resource", |kind| kind.noun()),
            )
        }
        CommandStepType::Bash | CommandStepType::Ssh => (
            format!("The Runner \"{}\"", command.runner_name_snapshot),
            "this command",
            "host",
        ),
    };
    if is_waiting {
        return format!("{who} did not pick up {what} within {CLAIM_TIMEOUT_SECONDS}s — it may be offline, restarting or busy with other work. Nothing was run on the {place}.");
    }
    let check_first = format!("Check the {place} before running a change again.");
    if is_silent {
        return format!("{who} stopped responding while {what} was running — it may have restarted or lost its connection. What the command did is unknown. {check_first}");
    }
    let seconds = (command.timeout_in_ms / 1000).max(1);
    format!("{who} did not report a result for {what} in time — it may have outlived its {seconds}s timeout. What the command did is unknown. {check_first}")
}

/// Hands `text` - the command itself, or its undo - to the agent `command` names, as the step
/// `step` of `fix`: the job it became. Nothing is handed over with OneUptime AI off, nor more
/// than [`MAX_COMMANDS_PER_HOUR`] an hour (`enqueueAiCommand`, `enqueueAiKubectlCommand`,
/// `enqueueAiResourceCommand`).
pub async fn hand_over(
    connection: &mut PgConnection,
    fix: &Suggestion,
    command: &PlanCommand,
    text: &str,
    step: &str,
    now: DateTime<Utc>,
) -> Result<Uuid, HandOverError> {
    if command.step_type == CommandStepType::Ssh {
        return Err(refused(REMOVED_SSH_COMMAND_MESSAGE));
    }
    let is_on: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("enableAi", TRUE) FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(fix.project_id)
    .fetch_optional(&mut *connection)
    .await?;
    if is_on != Some(true) {
        return Err(refused(AI_COMMANDS_OFF_ENQUEUE_MESSAGE));
    }
    let is_for_a_resource = command.step_type == CommandStepType::ResourceCommand;
    // A fix's dry runs have a brake of their own (`cloud_dry_run`): they never spend this one.
    let in_the_last_hour: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "RunnerJob"
           WHERE "projectId" = $1 AND "origin" = 'AiRemediation' AND "createdAt" > $2
             AND ("stepType" = 'ResourceCommand') = $3 AND COALESCE("stepId", '') NOT LIKE 'ai-dry-run-%'
             AND "deletedAt" IS NULL"#,
    )
    .bind(fix.project_id)
    .bind(now - chrono::Duration::hours(1))
    .bind(is_for_a_resource)
    .fetch_one(&mut *connection)
    .await?;
    if in_the_last_hour >= MAX_COMMANDS_PER_HOUR {
        return Err(refused(format!("This project has run {in_the_last_hour} AI remediation commands in the last hour, which is its limit ({MAX_COMMANDS_PER_HOUR}). No further AI commands can run this hour.")));
    }
    let agent = Uuid::parse_str(&command.runner_id)
        .map_err(|_| refused("The command names no agent to run it."))?;
    let target = Target::of(connection, fix, command, text, agent).await?;
    let job = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RunnerJob" ("_id", "createdAt", "updatedAt", "version", "projectId",
               "stepId", "runsOnGlobalRunner", "status", "stepType", "origin", "script",
               "payload", "timeoutInMs", "claimDeadlineAt", "aiRunId",
               "autoRemediationSuggestionId", "targetAgentId", "kubernetesClusterId",
               "targetKubernetesAiAgentId", "resourceType", "resourceId",
               "targetResourceAiAgentId", "createdByActorType")
           VALUES ($1, $2, $2, 1, $3, $4, FALSE, 'Pending', $5, 'AiRemediation', $6, $7, $8, $9,
                   $10, $11, $12, $13, $14, $15, $16, $17, 'System')"#,
    )
    .bind(job)
    .bind(now)
    .bind(fix.project_id)
    .bind(step)
    .bind(command.step_type.as_str())
    .bind(text)
    .bind(&target.payload)
    .bind(i32::try_from(command.timeout_in_ms).unwrap_or(60_000))
    .bind(now + chrono::Duration::seconds(CLAIM_TIMEOUT_SECONDS))
    .bind(fix.ai_run_id)
    .bind(fix.id)
    .bind(target.is_a_runner.then_some(agent))
    .bind(target.cluster)
    .bind(
        target
            .cluster
            .filter(|_| !target.is_a_runner)
            .map(|_| agent),
    )
    .bind(command.resource_type.map(|kind| kind.as_str()))
    .bind(target.resource)
    .bind(target.resource.map(|_| agent))
    .execute(&mut *connection)
    .await?;
    let wake_scope = if target.is_a_runner {
        format!("runner:{agent}")
    } else if target.cluster.is_some() {
        format!("k8s-agent:{agent}")
    } else {
        format!("resource-agent:{agent}")
    };
    let _ = sqlx::query("SELECT pg_notify('ou_runner_job_pending', $1)")
        .bind(wake_scope)
        .execute(&mut *connection)
        .await;
    Ok(job)
}

/// Where a command goes, and what its agent is given beside its text.
struct Target {
    cluster: Option<Uuid>,
    resource: Option<Uuid>,
    /// Whether a Runner runs it: the project's own, or the one in the cluster.
    is_a_runner: bool,
    payload: Value,
}

impl Target {
    /// The target of `command`, or why it has none: a Runner, a cluster's agent or a resource's
    /// has to be the project's, and still there; and what a change of a cloud account names has to
    /// be in the account's inventory.
    async fn of(
        connection: &mut PgConnection,
        fix: &Suggestion,
        command: &PlanCommand,
        text: &str,
        agent: Uuid,
    ) -> Result<Self, HandOverError> {
        match command.step_type {
            CommandStepType::Kubectl => {
                let cluster = id_of(command.kubernetes_cluster_id.as_deref())
                    .ok_or_else(|| refused("The kubectl command names no cluster."))?;
                let target =
                    cluster_executor::of_cluster(&mut *connection, fix.project_id, cluster).await?;
                let reached = target.and_then(|target| {
                    let executor = target.executor.filter(|executor| executor.id == agent)?;
                    Some((target.identifier, executor.is_legacy_runner))
                });
                let (identifier, is_a_runner) = reached.ok_or_else(|| {
                    refused(format!(
                        "The cluster's {} was replaced.",
                        place_of(command).agent()
                    ))
                })?;
                let judged = JudgedCommand::of_kubectl(text).map_err(|reason| {
                    refused(format!("Denied by the kubectl command policy: {reason}."))
                })?;
                Ok(Self {
                    cluster: Some(cluster),
                    resource: None,
                    is_a_runner,
                    payload: judged.into_payload(json!({
                        "clusterId": cluster,
                        "clusterIdentifier": identifier,
                    })),
                })
            }
            CommandStepType::ResourceCommand => {
                let resource = id_of(command.resource_id.as_deref())
                    .ok_or_else(|| refused("The resource command names no resource."))?;
                let kind = command
                    .resource_type
                    .ok_or_else(|| refused("The resource command names no resource."))?;
                let identifier: Option<Option<String>> = sqlx::query_scalar(
                    r#"SELECT "resourceIdentifier" FROM "ResourceAiAgent"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "resourceId" = $3
                         AND "resourceType" = $4 AND "deletedAt" IS NULL"#,
                )
                .bind(agent)
                .bind(fix.project_id)
                .bind(resource)
                .bind(kind.as_str())
                .fetch_optional(&mut *connection)
                .await?;
                let identifier = identifier.ok_or_else(|| {
                    refused(format!("The {} was replaced.", kind.agent_display_name()))
                })?;
                let policy_kind = kind.to_policy_type();
                let judged = JudgedCommand::of_resource(policy_kind, text).map_err(|reason| {
                    let noun = kind.noun();
                    refused(format!("Denied by the {noun} command policy: {reason}."))
                })?;
                let check = check_change(
                    &mut *connection,
                    fix.project_id,
                    policy_kind,
                    resource,
                    text,
                );
                if let ChangeCheck::Refused(why) = check.await? {
                    return Err(refused(why));
                }
                Ok(Self {
                    cluster: None,
                    resource: Some(resource),
                    is_a_runner: false,
                    payload: judged.into_payload(json!({
                        "resourceType": kind.as_str(),
                        "resourceId": resource,
                        "resourceIdentifier": identifier.unwrap_or_default(),
                    })),
                })
            }
            CommandStepType::Bash | CommandStepType::Ssh => {
                if let Some(reason) = shell::deny_reason(text) {
                    return Err(refused(format!(
                        "Denied by the remediation command policy: {reason}."
                    )));
                }
                let is_the_projects: bool = sqlx::query_scalar(
                    r#"SELECT EXISTS (SELECT 1 FROM "Runner"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                         AND lower("name") NOT LIKE 'kubernetes-agent/%')"#,
                )
                .bind(agent)
                .bind(fix.project_id)
                .fetch_one(&mut *connection)
                .await?;
                if !is_the_projects {
                    return Err(refused(
                        "The target Runner was not found or it does not belong to this project.",
                    ));
                }
                Ok(Self {
                    cluster: None,
                    resource: None,
                    is_a_runner: true,
                    payload: json!({ "command": text }),
                })
            }
        }
    }
}

fn id_of(text: Option<&str>) -> Option<Uuid> {
    text.and_then(|text| Uuid::parse_str(text.trim()).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(status: &str) -> AgentJob {
        AgentJob {
            id: Uuid::nil(),
            status: status.to_string(),
            output: None,
            exit_code: None,
            error_message: None,
            was_taken: true,
            claim_deadline_at: None,
            lease_expires_at: None,
        }
    }

    #[test]
    fn a_command_that_may_have_run_is_never_said_not_to_have() {
        assert_eq!(job("Running").ran(), Ran::Unknown);
        assert_eq!(job("Succeeded").ran(), Ran::ToItsEnd);
        // An agent took it, and nothing came back.
        assert_eq!(job("TimedOut").ran(), Ran::Unknown);
        let never_taken = AgentJob {
            was_taken: false,
            ..job("TimedOut")
        };
        assert_eq!(never_taken.ran(), Ran::Never);
        // Its agent refused it before it started anything.
        assert_eq!(job("Failed").ran(), Ran::Never);
        let exited = AgentJob {
            exit_code: Some(1),
            ..job("Failed")
        };
        assert_eq!(exited.ran(), Ran::ToItsEnd);
        for killed in [
            "Killed (timeout 60000ms)",
            "Killed (by a signal): kubectl did not come to its end.",
        ] {
            let stopped = AgentJob {
                error_message: Some(killed.to_string()),
                ..job("Failed")
            };
            assert_eq!(stopped.ran(), Ran::InPart, "{killed}");
        }
    }
}

#[cfg(test)]
#[path = "agent_job_tests.rs"]
mod coverage_tests;
