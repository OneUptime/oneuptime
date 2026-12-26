//! Somebody who is out of a project, and the job that takes away what they leave behind there.
//!
//! The job [`CLEAN_UP_JOB`] goes with the delete of their memberships. The server that made the
//! delete does it all at once, and the job what could not be done then
//! ([`ou_workers::after_a_change`]).

use super::leave_project;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::StepsLeft;
use ou_model_hooks::ScheduleRosterRefresherRelay;
use ou_workers::after_a_change::job_of_change;
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::queues::QueueName;
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

/// The job that takes away what somebody left behind in a project.
const CLEAN_UP_JOB: &str = "TeamMember:CleanUpAfterLeaving";

static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 1] = [JobSpec {
    name: CLEAN_UP_JOB,
    domain: JobDomain::Platform,
    kind: JobKind::OneOff,
    queue: QueueName::Worker,
    timeout_ms: 300_000,
    allow_overlap: false,
    is_enterprise: false,
}];

/// Somebody who is out of a project, as the job is told.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftProject {
    pub user_id: Uuid,
    pub project_id: Uuid,
    /// Whether one of the memberships they had was accepted: somebody who never joined never had
    /// the links of the project's shared calendars, so those stay as they are.
    pub had_joined: bool,
    /// When they left.
    pub at: DateTime<Utc>,
}

impl LeftProject {
    /// The job that goes with the delete that takes them out.
    pub(super) fn job(&self) -> JobWithRecord {
        job_of_change(CLEAN_UP_JOB, self)
    }
}

#[derive(Debug)]
struct CleanUpAfterLeaving {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for CleanUpAfterLeaving {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let person = LeftProject::deserialize(&ctx.payload["data"])
            .map_err(|error| HandlerError::Failed(error.to_string()))?;
        let left = StepsLeft::default();
        // The job that works out due rosters, every minute, tells whoever comes on call.
        let rosters = ScheduleRosterRefresherRelay::default();
        let report = leave_project(&self.deps.service, &rosters, &person, &left).await;
        let LeftProject {
            user_id,
            project_id,
            ..
        } = person;
        if left.are_any() {
            return Err(HandlerError::Failed(format!(
                "Not all that user {user_id} left behind in project {project_id} could be taken away: the log says why."
            )));
        }
        Ok(JobExecutionResult {
            records_processed: u64::from(report.ran),
            summary: format!(
                "Took away what user {user_id} had left behind in project {project_id}."
            ),
        })
    }
}

/// Puts the job on the worker's executors.
pub(crate) fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
    let executor = CleanUpAfterLeaving { deps: deps.clone() };
    registry.register_job(CLEAN_UP_JOB, Arc::new(executor));
}
