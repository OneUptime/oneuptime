//! Sends the emails that are owed until they went out ([`ou_notifications::owed_emails`]).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::support::ExecutorDeps;
use crate::queues::QueueName;
use async_trait::async_trait;
use ou_notifications::owed_emails::SEND_OWED_EMAIL_JOB;
use std::sync::Arc;

static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 1] = [JobSpec {
    name: SEND_OWED_EMAIL_JOB,
    domain: JobDomain::Platform,
    kind: JobKind::OneOff,
    queue: QueueName::Worker,
    timeout_ms: 300_000,
    allow_overlap: false,
    is_enterprise: false,
}];

pub(crate) fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor = SendOwedEmail { deps: deps.clone() };
    registry.register_job(SEND_OWED_EMAIL_JOB, Arc::new(executor));
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
}

#[derive(Debug)]
struct SendOwedEmail {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for SendOwedEmail {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let mail = self.deps.effective_mail_service();
        let sent = mail
            .send_owed_email_of(&ctx.payload)
            .await
            .map_err(HandlerError::Failed)?;
        let summary = match sent {
            0 => "The email was refused.",
            _ => "Sent the email.",
        };
        Ok(JobExecutionResult {
            records_processed: sent,
            summary: summary.to_string(),
        })
    }
}
