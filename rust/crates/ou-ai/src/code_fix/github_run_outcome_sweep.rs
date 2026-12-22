//! One tick of `AIAgent:ReportGitHubRunOutcomes` (Node's `GitHubRunOutcomeSweep`): each
//! GitHub run still owed its answer, the longest waiting first, is answered in its thread
//! and marked so it is not answered twice.
//!
//! A write GitHub did not take is told apart. One it refuses for good - the thread deleted,
//! the repository archived, the App without the permission - marks the run, as a run with
//! no usable context is marked: tried every minute for a day it would cost 1,440 failed
//! writes and the installation's rate limit, and change nothing. One it may take later -
//! an outage, a rate limit - holds the run back 2, 5 and then 15 minutes at a time, or
//! until the time GitHub asked for, and the read waits for it: the runs GitHub keeps
//! failing do not fill the batch ahead of one that just finished, and every answer still
//! lands once GitHub is back.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_code_host::github::app::GitHubApp;
use ou_code_host::github::binding::is_installation_bound_to_project;
use ou_db_pg::PgService;
use sqlx::PgPool;

use super::github_run_reply::{
    defer_report, deliver_outcome, find_runs_awaiting_report, has_reportable_context,
    mark_reported, mark_unreportable, needs_outcome_report, FinishedGitHubRun, OutcomeDelivery,
};

/// The job that runs a tick of the sweep every minute.
pub const JOB_NAME: &str = "AIAgent:ReportGitHubRunOutcomes";

/// The most runs one tick answers: far above any real backlog, a bound and not a target.
pub const SWEEP_BATCH_SIZE: i64 = 100;

/// How far back a tick looks: an answer GitHub could not take for a whole day is no longer
/// worth posting, and without a horizon the read would scan every GitHub run ever finished.
pub const REPORT_WINDOW_HOURS: i64 = 24;

/// What one tick did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// Runs whose thread got its answer.
    pub answered: u64,
    /// Runs whose answer GitHub refuses for good, marked so they are not tried again.
    pub refused_for_good: u64,
    /// Runs GitHub could not take the answer of now, held back to be tried again.
    pub deferred: u64,
    /// Runs whose installation is no longer their project's: nothing written, marked.
    pub not_bound: u64,
    /// Runs with no usable conversation to answer, marked.
    pub unusable: u64,
    /// Runs that could not be handled (a database or other failure), left to the next tick.
    pub failed: u64,
    /// What went wrong with the first of them.
    pub first_error: Option<String>,
}

impl SweepReport {
    /// Every run the tick handled, failed or not.
    pub fn handled(&self) -> u64 {
        self.answered
            + self.refused_for_good
            + self.deferred
            + self.not_bound
            + self.unusable
            + self.failed
    }

    /// The tick in words, for the job's run history.
    pub fn summary(&self) -> String {
        format!(
            "answered {} GitHub thread(s); {} refused for good, {} to try again, {} no longer bound to their project, {} with no usable conversation, {} failed",
            self.answered,
            self.refused_for_good,
            self.deferred,
            self.not_bound,
            self.unusable,
            self.failed
        )
    }

    fn fail(&mut self, error: String) {
        self.failed += 1;
        if self.first_error.is_none() {
            self.first_error = Some(error);
        }
    }
}

/// The sweep: where runs are read and marked, which project an installation is bound to,
/// the App it answers as (none when the server has no GitHub App), and the Dashboard its
/// answers link to.
#[derive(Clone)]
pub struct GitHubRunOutcomeSweep {
    pool: PgPool,
    db: Arc<PgService>,
    github_app: Option<Arc<GitHubApp>>,
    dashboard_url: String,
}

impl std::fmt::Debug for GitHubRunOutcomeSweep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHubRunOutcomeSweep")
            .field("has_github_app", &self.github_app.is_some())
            .field("dashboard_url", &self.dashboard_url)
            .finish_non_exhaustive()
    }
}

impl GitHubRunOutcomeSweep {
    /// The sweep over `pool` and `db`, answering as `github_app`, linking to the Dashboard
    /// at `dashboard_url` (`https://<host>/dashboard`).
    pub fn new(
        pool: PgPool,
        db: Arc<PgService>,
        github_app: Option<Arc<GitHubApp>>,
        dashboard_url: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            db,
            github_app,
            dashboard_url: dashboard_url.into(),
        }
    }

    /// One tick at `now` (`sweepOnce`): the runs still owed their answer and due a try, at
    /// most [`SWEEP_BATCH_SIZE`] of them, finished in the last [`REPORT_WINDOW_HOURS`], each
    /// answered while `keep_going` says so. Fails only when the runs cannot be read; one
    /// run's failure is counted, and never stops the rest.
    pub async fn sweep_once(
        &self,
        now: DateTime<Utc>,
        keep_going: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<SweepReport, sqlx::Error> {
        let since = now - Duration::hours(REPORT_WINDOW_HOURS);
        let runs = find_runs_awaiting_report(&self.pool, since, SWEEP_BATCH_SIZE, now).await?;
        let mut report = SweepReport::default();
        for run in &runs {
            if !keep_going() {
                break;
            }
            self.report_run(run, now, &mut report).await;
        }
        Ok(report)
    }

    async fn report_run(
        &self,
        run: &FinishedGitHubRun,
        now: DateTime<Utc>,
        report: &mut SweepReport,
    ) {
        let Some(context) = needs_outcome_report(run) else {
            // The claim guard fails a run with an incomplete context, which leaves it
            // finished with that context: without a mark, every tick of the day would read
            // it and skip it again.
            if !has_reportable_context(run) {
                tracing::warn!(
                    "GitHub run {} has no usable GitHub context to report to. Marking it so the sweep stops retrying.",
                    run.id
                );
                match mark_unreportable(&self.pool, run.id).await {
                    Ok(()) => report.unusable += 1,
                    Err(error) => report.fail(format!(
                        "Could not mark GitHub run {} unreportable: {error}",
                        run.id
                    )),
                }
            }
            return;
        };
        if let Err(error) = self.answer(run, &context, now, report).await {
            // One repository's problem must not stop the sweep, and a run left unmarked is
            // read again next tick.
            tracing::error!(
                "Could not report GitHub run {} back to its thread: {error}",
                run.id
            );
            report.fail(format!(
                "Could not report GitHub run {} back to its thread: {error}",
                run.id
            ));
        }
    }

    async fn answer(
        &self,
        run: &FinishedGitHubRun,
        context: &super::github_run_reply::ReplyContext,
        now: DateTime<Utc>,
        report: &mut SweepReport,
    ) -> Result<(), String> {
        // The installation's binding is read again before anything is written. A run can
        // finish after its App was uninstalled or moved, and the App's JWT mints a token for
        // whichever installation it is handed: "this run says installation N" is no
        // authority to act as installation N (GHSA-xx95-gmcf-7q86).
        let is_bound = is_installation_bound_to_project(
            &self.db,
            run.project_id,
            &context.github.installation_id,
        )
        .await
        .map_err(|error| error.to_string())?;
        if !is_bound {
            tracing::warn!(
                "Not reporting run {} to GitHub: installation {} is no longer bound to project {}. Marking it reported so the sweep does not retry forever.",
                run.id,
                context.github.installation_id,
                run.project_id
            );
            mark_reported(&self.pool, run.id)
                .await
                .map_err(|error| error.to_string())?;
            report.not_bound += 1;
            return Ok(());
        }
        let delivery = deliver_outcome(
            &self.pool,
            self.github_app.as_deref(),
            &self.dashboard_url,
            run,
            context,
            now,
        )
        .await
        .map_err(|error| error.to_string())?;
        match delivery {
            OutcomeDelivery::Delivered => {
                mark_reported(&self.pool, run.id)
                    .await
                    .map_err(|error| error.to_string())?;
                report.answered += 1;
            }
            OutcomeDelivery::RefusedForGood { reason } => {
                tracing::warn!(
                    "GitHub refuses the outcome of run {} for good ({reason}). Marking it so the sweep stops retrying.",
                    run.id
                );
                mark_unreportable(&self.pool, run.id)
                    .await
                    .map_err(|error| error.to_string())?;
                report.refused_for_good += 1;
            }
            OutcomeDelivery::Failed {
                reason,
                retry_not_before,
            } => {
                let next_at = defer_report(&self.pool, run.id, context, now, retry_not_before)
                    .await
                    .map_err(|error| error.to_string())?;
                tracing::info!(
                    "GitHub could not take the outcome of run {} ({reason}); trying again at {}.",
                    run.id,
                    super::github_run_reply::iso_time(next_at)
                );
                report.deferred += 1;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "github_run_outcome_sweep_tests.rs"]
mod coverage_tests;
