//! Runs OneUptime AI's Data Security jobs (Node's `Workers/Jobs/DataSecurity/DataSecurityJobs.ts`
//! at `9d77202ce4e`):
//!
//! - OneUptime AI's work on one issue that opened, or opened again (`DataSecurity:AiEvaluateIssue`).
//!   The owners' email it holds is sent by [`crate::data_security::executor`].
//! - A project's issues grouped by what made them, and each open group whose facts changed
//!   named by OneUptime AI (`DataSecurity:GroupIssues`). It is registered here over
//!   [`crate::data_security::executor`]'s, which groups but names nothing: a server's registry
//!   holds this one, with the project's AI.
//! - The exposure a Critical issue opened a security case for, assessed on its own
//!   (`DataSecurity:AssessExposure`): this server starts the assessment, and writes none of it up
//!   yet ([`crate::data_security::exposure::run`]).
//! - Every day, OneUptime AI's owners for the stores that have none, in each project with
//!   automatic Data Security AI on (`DataSecurity:ProposeStoreOwners` queues
//!   `DataSecurity:ProposeProjectStoreOwners` per project); a few minutes after a store's owners
//!   are proposed, the owner rules they share (`DataSecurity:ProposeOwnerRules`).
//!
//! While Data Security is switched off on the server, its schedule queues nothing.

use super::engine::evaluate_issue;
use super::group_naming::name_groups;
use super::jobs::{
    automatic_ai_projects, queue_store_owner_proposals, PROPOSE_OWNER_RULES_JOB,
    PROPOSE_STORE_OWNERS_JOB, PROPOSE_STORE_OWNERS_SCHEDULE,
};
use super::owners::rules::propose_owner_rules;
use super::owners::run::run as propose_store_owners;
use crate::data_security::exposure::assessment::Desk;
use crate::data_security::exposure::run::run as assess_exposure;
use crate::data_security::grouper::Grouper;
use crate::data_security::jobs::{AI_EVALUATE_ISSUE_JOB, ASSESS_EXPOSURE_JOB, GROUP_ISSUES_JOB};
use async_trait::async_trait;
use chrono::Utc;
use ou_ai::ProjectLlm;
use ou_db_pg::server_products::{ProductKey, ServerProductsSource};
use ou_model_hooks::DashboardUrl;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// The jobs [`DataSecurityAiExecutor`] runs.
pub const JOBS: [&str; 6] = [
    AI_EVALUATE_ISSUE_JOB,
    ASSESS_EXPOSURE_JOB,
    GROUP_ISSUES_JOB,
    PROPOSE_OWNER_RULES_JOB,
    PROPOSE_STORE_OWNERS_JOB,
    PROPOSE_STORE_OWNERS_SCHEDULE,
];

/// Runs [`JOBS`], asking the project's AI through `llm`.
#[derive(Debug)]
pub struct DataSecurityAiExecutor {
    deps: ExecutorDeps,
    llm: Arc<dyn ProjectLlm>,
    products: ServerProductsSource,
}

impl DataSecurityAiExecutor {
    /// Runs them with `deps`, asking OneUptime AI through `llm`.
    pub fn new(deps: ExecutorDeps, llm: Arc<dyn ProjectLlm>) -> Self {
        // The server says at its start what it refuses in its environment.
        let products = ServerProductsSource::from_env(&deps.env, &mut Vec::new());
        Self {
            deps,
            llm,
            products,
        }
    }

    /// Whether Data Security is switched off on the server: its schedule then has nothing to do.
    async fn is_data_security_off(&self) -> bool {
        self.products
            .off_through(&self.deps.service)
            .await
            .contains_key(&ProductKey::DataSecurity)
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

fn count(records: usize) -> u64 {
    u64::try_from(records).unwrap_or(u64::MAX)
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
            ASSESS_EXPOSURE_JOB => {
                let (Some(project_id), Some(security_case_id), Some(issue_id)) = (
                    id_in(&ctx.payload, "projectId"),
                    id_in(&ctx.payload, "securityCaseId"),
                    id_in(&ctx.payload, "dataSecurityIssueId"),
                ) else {
                    return Ok(done(0, "The job names no security case".into()));
                };
                let dashboard = DashboardUrl::from_env(&self.deps.env);
                let desk = Desk {
                    service: self.deps.service.as_ref(),
                    pool: &self.deps.pool,
                    clickhouse: self.deps.clickhouse.as_ref(),
                    dashboard: &dashboard,
                    project_id,
                    now: Utc::now(),
                };
                let outcome = assess_exposure(&desk, security_case_id, issue_id).await;
                Ok(done(
                    u64::from(outcome.started),
                    match (outcome.started, outcome.skipped) {
                        (true, _) => format!(
                            "Security case {security_case_id}: its exposure assessment started"
                        ),
                        (false, Some(why)) => {
                            format!("Security case {security_case_id}: {}", why.as_str())
                        }
                        (false, None) => format!(
                            "Security case {security_case_id}: its exposure could not be assessed"
                        ),
                    },
                ))
            }
            GROUP_ISSUES_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let grouper = Grouper {
                    service: &self.deps.service,
                    pool: &self.deps.pool,
                    clickhouse: self.deps.clickhouse.as_ref(),
                };
                let now = Utc::now();
                let outcome = grouper
                    .group_project(project_id, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                // OneUptime AI names each open group whose name is not of its facts as they are
                // now, while the project's AI works on its Data Security issues.
                let named = name_groups(
                    &self.deps,
                    self.llm.as_ref(),
                    project_id,
                    &outcome.open_group_ids,
                    now,
                )
                .await;
                Ok(done(
                    count(outcome.open_groups),
                    format!(
                        "Project {project_id}: {} open groups, {} made, {} changed, {} deleted, {} issues moved, {named} named",
                        outcome.open_groups,
                        outcome.created,
                        outcome.updated,
                        outcome.deleted,
                        outcome.issues_moved
                    ),
                ))
            }
            PROPOSE_STORE_OWNERS_SCHEDULE => {
                if self.is_data_security_off().await {
                    return Ok(done(0, "Data Security is off".into()));
                }
                let projects = automatic_ai_projects(&self.deps.pool)
                    .await
                    .map_err(|error| HandlerError::Failed(error.to_string()))?;
                let mut queued = 0usize;
                for project_id in projects {
                    if ctx.deadline.has_passed() {
                        break;
                    }
                    queued += usize::from(
                        queue_store_owner_proposals(&self.deps.pool, project_id, None).await,
                    );
                }
                Ok(done(
                    count(queued),
                    format!("Queued OneUptime AI's owners for the stores of {queued} projects"),
                ))
            }
            PROPOSE_STORE_OWNERS_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let outcome = propose_store_owners(
                    &self.deps,
                    self.llm.as_ref(),
                    project_id,
                    id_in(&ctx.payload, "cloudConnectionId"),
                    Utc::now(),
                )
                .await;
                Ok(done(
                    count(outcome.issues_queued + outcome.stores_proposed),
                    match outcome.skipped {
                        Some(why) => format!("Project {project_id}: {why}"),
                        None => format!(
                            "Project {project_id}: {} issues handed to OneUptime AI, owners proposed for {} stores",
                            outcome.issues_queued, outcome.stores_proposed
                        ),
                    },
                ))
            }
            PROPOSE_OWNER_RULES_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let proposed = propose_owner_rules(&self.deps, project_id, Utc::now()).await;
                Ok(done(
                    count(proposed),
                    format!("Project {project_id}: {proposed} owner rules proposed"),
                ))
            }
            other => Err(HandlerError::Failed(format!(
                "{other} is no job of Data Security's OneUptime AI"
            ))),
        }
    }
}
