//! Scheduled cloud cost reports (Node's `CloudCostReportBuilder`,
//! `CloudCostReportSender`, `CloudCostReportSchedule` and
//! `CloudCostReportAPI`): each report's figures, read as each reader may
//! read them, sent on the report's own schedule and in its time zone to
//! the people and teams it names, its addresses outside the project and
//! its Slack channels - with the figures attached as a CSV - and shown on
//! the Reports page before it goes out.
//!
//! - [`figures`]: the savings, commitments and unusual days a report adds.
//! - [`content`]: what a report says, read for one reader.
//! - [`words`]: the same in the reader's words.
//! - [`email`]: as an email.
//! - [`channels`]: posted in Slack.
//! - [`sender`]: sent to everyone it goes to.
//! - [`job`]: the job that sends the reports due.
//! - [`routes`]: the preview and the copy a person sends themselves.
//!
//! A report of a cost view or of a cost group reads the view's allocation,
//! which this server does not work out yet, and posting in a Microsoft
//! Teams channel is not served yet: both say so where they are asked for.

pub mod channels;
pub mod content;
pub mod email;
pub mod figures;
pub mod job;
pub mod routes;
pub mod sender;
pub mod words;

use async_trait::async_trait;
use chrono::Utc;
use ou_notifications::slack::SlackClient;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use sender::ReportSender;
use std::sync::Arc;

/// The job that sends the reports due, every minute.
pub const SEND_CLOUD_COST_REPORTS_JOB: &str = "Cloud:SendCloudCostReports";

/// `Cloud:SendCloudCostReports`.
#[derive(Debug)]
pub struct SendCloudCostReports {
    sender: Result<ReportSender, String>,
}

impl SendCloudCostReports {
    /// The job, sending with `sender`, or failing each run with why it
    /// cannot send.
    pub fn new(sender: Result<ReportSender, String>) -> Self {
        Self { sender }
    }
}

#[async_trait]
impl DomainJobExecutor for SendCloudCostReports {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let sender = self
            .sender
            .as_ref()
            .map_err(|error| HandlerError::Failed(error.clone()))?;
        let sent = job::send_due(sender, Utc::now(), Some(&ctx.deadline))
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: sent,
            summary: format!("Sent {sent} cloud cost report(s)."),
        })
    }
}

/// Puts the report job on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        SEND_CLOUD_COST_REPORTS_JOB,
        Arc::new(SendCloudCostReports::new(ReportSender::from_executor_deps(
            deps,
            SlackClient::default(),
        ))),
    );
}
