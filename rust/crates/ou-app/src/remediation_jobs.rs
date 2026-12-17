//! The jobs over the fixes OneUptime AI proposes and makes (`ou_ai::auto_remediation`, #14507),
//! as the background jobs run them: each tick reads and writes through the jobs' own stores,
//! posts through the server's workspace engine, and names the product as the installation does.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_ai::auto_remediation::{stranded, RemediationServices};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;

/// Registers the jobs over OneUptime AI's fixes, which read and write through `deps`.
pub fn register_executors(executors: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    executors.register_job(
        stranded::JOB_NAME,
        Arc::new(SettleStrandedFixes(deps.clone())),
    );
}

/// What a tick reads, writes and posts through, with the name the product goes by now.
async fn services(deps: &ExecutorDeps) -> RemediationServices {
    RemediationServices::new(
        deps.pool.clone(),
        Arc::clone(&deps.service),
        Arc::clone(&deps.workspace_messaging),
    )
    .with_product_name(deps.branding.product_name().await)
}

/// `AutoRemediation:SettleStrandedSuggestions` ([`ou_ai::auto_remediation::stranded`]).
#[derive(Debug)]
struct SettleStrandedFixes(ExecutorDeps);

#[async_trait]
impl DomainJobExecutor for SettleStrandedFixes {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deadline = ctx.deadline.clone();
        let keep_going = move || !deadline.has_passed();
        let services = services(&self.0).await;
        let report = stranded::settle_stranded_suggestions(&services, Utc::now(), &keep_going)
            .await
            .map_err(|error| {
                HandlerError::Failed(format!("The stranded fixes could not be read: {error}"))
            })?;
        if report.failed > 0 {
            ctx.report.partial(
                "fixes",
                report.failed,
                report.settled(),
                report.first_error.clone(),
            );
        }
        Ok(JobExecutionResult {
            records_processed: report.settled(),
            summary: format!("{}: {}", spec.name, report.summary()),
        })
    }
}
