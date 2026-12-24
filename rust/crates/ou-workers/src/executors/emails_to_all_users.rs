//! Sends the emails to all users ([`ou_notifications::emails_to_all_users`]).

use std::sync::Arc;

use async_trait::async_trait;
use ou_notifications::emails_to_all_users::{EmailsToAllUsers, SEND_EMAIL_TO_ALL_USERS_JOB};

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::support::ExecutorDeps;
use crate::queues::QueueName;

static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 1] = [JobSpec {
    name: SEND_EMAIL_TO_ALL_USERS_JOB,
    domain: JobDomain::Platform,
    kind: JobKind::OneOff,
    queue: QueueName::Worker,
    // A run gives the others their turn after a minute, but a slow mail server may take several
    // for the last of its emails.
    timeout_ms: 900_000,
    allow_overlap: false,
    is_enterprise: false,
}];

pub(crate) fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor = SendEmailToAllUsers { deps: deps.clone() };
    registry.register_job(SEND_EMAIL_TO_ALL_USERS_JOB, Arc::new(executor));
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
}

#[derive(Debug)]
struct SendEmailToAllUsers {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for SendEmailToAllUsers {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let mail = self.deps.effective_mail_service();
        let ends = ctx.deadline_or_shutdown();
        let run = EmailsToAllUsers::new(self.deps.pool.clone())
            .send_on(&mail, &ctx.payload, &|| ends.has_passed())
            .await
            .map_err(|error| HandlerError::Failed(error.to_string()))?;
        match run.goes_on_after {
            Some(wait) => Err(HandlerError::NotItsTurn {
                wait,
                reason: format!("emailed {} people, and others still wait", run.sent),
            }),
            None => Ok(JobExecutionResult {
                records_processed: run.sent,
                summary: "Everybody it could be sent to has the email.".to_string(),
            }),
        }
    }
}
