//! A read-only command an AI agent runs, waited for (Node's `KubectlJobRunner` and
//! `ResourceCommandJobRunner`, #14462): the model gets what the command printed, or why
//! nothing came back. A command that was only sent is no answer to anything.
//!
//! The job is a `RunnerJob` the agent claims, runs and reports on. One nobody claims by its
//! claim deadline, or whose agent stops answering, is ended here as timed out, so an agent that
//! comes back later does not run a command no one waits for.

use ou_runtime::job_places::WaitsOutside;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::agentic::ToolExecutionOutcome;
use crate::toolbox::EnqueuedAgentJob;

/// How often the job is looked at.
const POLL_INTERVAL: Duration = Duration::from_millis(1_000);
/// How long past its timeout a command's result may still arrive.
const REPORT_GRACE_SECONDS: i64 = 15;

/// Who runs the command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentKind {
    /// A cluster's Kubernetes AI agent, with kubectl.
    Kubernetes,
    /// A resource's AI agent: a host's, a container host's, a hypervisor's, a database's.
    Resource,
}

impl AgentKind {
    const fn name(self) -> &'static str {
        match self {
            Self::Kubernetes => "Kubernetes AI agent",
            Self::Resource => "resource's AI agent",
        }
    }
}

/// The job as it stands.
#[derive(Debug, Clone, Default, PartialEq)]
struct JobState {
    status: String,
    output: String,
    exit_code: Option<i32>,
    error_message: Option<String>,
    claimed_at: Option<DateTime<Utc>>,
    timeout_in_ms: i32,
}

impl JobState {
    /// Whether nothing more will happen to it (`isTerminalAgentJobStatus`).
    fn is_over(&self) -> bool {
        matches!(
            self.status.as_str(),
            "Succeeded" | "Completed" | "Failed" | "TimedOut" | "Cancelled"
        )
    }

    /// What the model is told: the output of a command that succeeded, and for any other why
    /// it has no result to go on.
    fn outcome(&self, command: &str, agent: AgentKind) -> ToolExecutionOutcome {
        let output = self.output.trim_end();
        if matches!(self.status.as_str(), "Succeeded" | "Completed") {
            let text = if output.trim().is_empty() {
                format!("$ {command}\n(the command succeeded and printed nothing)")
            } else {
                format!("$ {command}\n{output}")
            };
            return ToolExecutionOutcome {
                success: true,
                text,
                row_count: Some(
                    output
                        .lines()
                        .filter(|line| !line.trim().is_empty())
                        .count(),
                ),
                error_message: None,
                details: None,
            };
        }
        let agent = agent.name();
        let why = match (self.status.as_str(), self.claimed_at) {
            ("TimedOut", None) => format!("The {agent} did not pick up this command in time — it may be offline, restarting or busy with other work. Nothing was run."),
            ("TimedOut", Some(_)) => format!("The {agent} took this command but did not report a result in time. Whether it ran, and what it did, is unknown."),
            ("Cancelled", _) => "This command was cancelled before it finished.".to_string(),
            _ => self
                .error_message
                .clone()
                .filter(|message| !message.trim().is_empty())
                .unwrap_or_else(|| match self.exit_code {
                    Some(code) => format!("The command ended with exit code {code}."),
                    None => "The command failed.".to_string(),
                }),
        };
        // What a failed command printed is often why it failed.
        let text = if output.trim().is_empty() {
            format!("$ {command}\n{why}")
        } else {
            format!("$ {command}\n{why}\n{output}")
        };
        ToolExecutionOutcome {
            success: false,
            text: text.clone(),
            row_count: None,
            error_message: Some(text),
            details: None,
        }
    }
}

async fn read_job(pool: &PgPool, job_id: Uuid) -> Result<JobState, String> {
    let row = sqlx::query(
        r#"SELECT "status", "output", "exitCode", "errorMessage", "claimedAt", "timeoutInMs"
             FROM "RunnerJob" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(job_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("could not read the command's result: {error}"))?
    .ok_or_else(|| "The command's job is gone, so its result is not known.".to_string())?;
    let read = || -> Result<JobState, sqlx::Error> {
        Ok(JobState {
            status: row.try_get("status")?,
            output: row
                .try_get::<Option<String>, _>("output")?
                .unwrap_or_default(),
            exit_code: row.try_get("exitCode")?,
            error_message: row.try_get("errorMessage")?,
            claimed_at: row.try_get("claimedAt")?,
            timeout_in_ms: row.try_get("timeoutInMs")?,
        })
    };
    read().map_err(|error| format!("could not read the command's result: {error}"))
}

/// Ends a job still where `status` says as timed out; whether this did.
async fn time_out(pool: &PgPool, job_id: Uuid, from: &[&str]) -> Result<bool, String> {
    let from: Vec<String> = from.iter().map(|status| (*status).to_string()).collect();
    sqlx::query(
        r#"UPDATE "RunnerJob" SET "status" = 'TimedOut', "completedAt" = now(), "updatedAt" = now()
            WHERE "_id" = $1 AND "status" = ANY($2)"#,
    )
    .bind(job_id)
    .bind(from)
    .execute(pool)
    .await
    .map(|done| done.rows_affected() > 0)
    .map_err(|error| format!("could not end a command nobody answered: {error}"))
}

/// What the command printed, once its agent has run it (`waitForJobWithHeartbeat` and
/// `readFinishedJob`).
pub(crate) async fn finished(
    pool: &PgPool,
    job: &EnqueuedAgentJob,
    agent: AgentKind,
    command: &str,
) -> Result<ToolExecutionOutcome, String> {
    loop {
        let state = read_job(pool, job.job_id).await?;
        if state.is_over() {
            return Ok(state.outcome(command, agent));
        }
        let now = Utc::now();
        let expired_from: Option<&[&str]> = match state.claimed_at {
            None if now > job.claim_deadline_at => Some(&["Pending"]),
            Some(claimed_at)
                if now
                    > claimed_at
                        + chrono::Duration::milliseconds(i64::from(state.timeout_in_ms))
                        + chrono::Duration::seconds(REPORT_GRACE_SECONDS) =>
            {
                Some(&["Claimed", "Running"])
            }
            _ => None,
        };
        if let Some(from) = expired_from {
            time_out(pool, job.job_id, from).await?;
            continue;
        }
        tokio::time::sleep(POLL_INTERVAL).outside().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(status: &str) -> JobState {
        JobState {
            status: status.to_string(),
            ..JobState::default()
        }
    }

    #[test]
    fn the_model_is_given_what_the_command_printed() {
        let outcome = JobState {
            output: "NAME   READY\ncheckout-1   0/1\n".to_string(),
            exit_code: Some(0),
            ..state("Succeeded")
        }
        .outcome("kubectl get pods", AgentKind::Kubernetes);
        assert!(outcome.success);
        assert_eq!(
            outcome.text,
            "$ kubectl get pods\nNAME   READY\ncheckout-1   0/1"
        );
        assert_eq!(outcome.row_count, Some(2));
        let silent = state("Succeeded").outcome("kubectl get pods", AgentKind::Kubernetes);
        assert!(silent.success);
        assert!(silent.text.ends_with("printed nothing)"));
        assert_eq!(silent.row_count, Some(0));
    }

    #[test]
    fn a_command_without_a_result_says_why() {
        let words = |state: JobState| {
            let outcome = state.outcome("uptime", AgentKind::Resource);
            assert!(!outcome.success);
            outcome.error_message.unwrap_or_default()
        };
        assert!(words(state("TimedOut")).contains("Nothing was run."));
        assert!(words(JobState {
            claimed_at: Some(Utc::now()),
            ..state("TimedOut")
        })
        .contains("is unknown."));
        assert_eq!(
            words(JobState {
                error_message: Some("Exit code 1: not found".to_string()),
                output: "sh: uptime: not found\n".to_string(),
                ..state("Failed")
            }),
            "$ uptime\nExit code 1: not found\nsh: uptime: not found"
        );
        assert_eq!(
            words(JobState {
                exit_code: Some(2),
                ..state("Failed")
            }),
            "$ uptime\nThe command ended with exit code 2."
        );
    }
}

#[cfg(test)]
#[path = "agent_command_tests.rs"]
mod coverage_tests;
