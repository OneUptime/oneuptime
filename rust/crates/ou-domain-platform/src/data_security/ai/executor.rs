//! Runs OneUptime AI's Data Security jobs (Node's `Workers/Jobs/DataSecurity/DataSecurityJobs.ts`
//! at `9d77202ce4e`): OneUptime AI's work on one issue that opened, or opened again
//! (`DataSecurity:AiEvaluateIssue`). The owners' email it holds is sent by
//! [`crate::data_security::executor`].

use super::engine::evaluate_issue;
use crate::data_security::jobs::AI_EVALUATE_ISSUE_JOB;
use async_trait::async_trait;
use chrono::Utc;
use ou_ai::ProjectLlm;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// The jobs [`DataSecurityAiExecutor`] runs.
pub const JOBS: [&str; 1] = [AI_EVALUATE_ISSUE_JOB];

/// Runs [`JOBS`], asking the project's AI through `llm`.
#[derive(Debug)]
pub struct DataSecurityAiExecutor {
    deps: ExecutorDeps,
    llm: Arc<dyn ProjectLlm>,
}

impl DataSecurityAiExecutor {
    /// Runs them with `deps`, asking OneUptime AI through `llm`.
    pub fn new(deps: ExecutorDeps, llm: Arc<dyn ProjectLlm>) -> Self {
        Self { deps, llm }
    }
}

/// Registers [`DataSecurityAiExecutor`] for each of [`JOBS`].
pub fn register_executors(
    registry: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    llm: Arc<dyn ProjectLlm>,
) {
    let executor: Arc<dyn DomainJobExecutor> =
        Arc::new(DataSecurityAiExecutor::new(deps.clone(), llm));
    for job_name in JOBS {
        registry.register_job(job_name, Arc::clone(&executor));
    }
}

/// The id a job's payload holds under `key` (`readId`).
fn id_in(payload: &Value, key: &str) -> Option<Uuid> {
    let data = payload.get("data").unwrap_or(payload);
    Uuid::parse_str(data.get(key)?.as_str()?.trim()).ok()
}

fn done(records: u64, summary: String) -> JobExecutionResult {
    JobExecutionResult {
        records_processed: records,
        summary,
    }
}

#[async_trait]
impl DomainJobExecutor for DataSecurityAiExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        match spec.name {
            AI_EVALUATE_ISSUE_JOB => {
                let (Some(project_id), Some(issue_id)) = (
                    id_in(&ctx.payload, "projectId"),
                    id_in(&ctx.payload, "dataSecurityIssueId"),
                ) else {
                    return Ok(done(0, "The job names no issue".into()));
                };
                let evaluation = evaluate_issue(
                    &self.deps,
                    self.llm.as_ref(),
                    project_id,
                    issue_id,
                    Utc::now(),
                )
                .await;
                Ok(match evaluation {
                    None => done(
                        0,
                        format!(
                            "Issue {issue_id}: OneUptime AI is off, or the issue is no longer open"
                        ),
                    ),
                    Some(evaluation) => {
                        let what: Vec<String> = evaluation
                            .entries
                            .iter()
                            .map(|entry| {
                                format!("{} {}", entry.work.as_str(), entry.reason.as_str())
                            })
                            .collect();
                        let summary = match evaluation.skip_reason {
                            Some(reason) if what.is_empty() => {
                                format!("Issue {issue_id}: {}", reason.as_str())
                            }
                            _ => format!("Issue {issue_id}: {}", what.join(", ")),
                        };
                        done(u64::from(evaluation.did_act), summary)
                    }
                })
            }
            other => Err(HandlerError::Failed(format!(
                "{other} is no job of Data Security's OneUptime AI"
            ))),
        }
    }
}
