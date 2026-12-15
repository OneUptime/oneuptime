//! `OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions` (Node's
//! `Jobs/OnCallDutyPolicyExecutionLog/TimeoutStuckExecutions.ts`), every minute.
//!
//! A policy's run moves from Scheduled to Started to Executing in seconds. One still Scheduled,
//! or still Started, five minutes after it was written did not finish starting: the process
//! stopped as it started, or a database error its create could not hand on. A run that waited to
//! page (`OnCallDutyPolicyRunWait`) is stuck only five minutes after its `pagingStartsAt`.
//!
//! A policy's run is handed to its escalation (Executing), which pages what its start did not:
//! from its first rule at once, due when its page was, when no rule was recorded on it, or on
//! from the rule recorded, the way every run moves on - claimed, so nobody is paged twice
//! (`handStartedRunToEscalation`, issue #8405). A page again whose process stopped before it
//! kept its start has that start kept first, from its page again in flight, so its escalation
//! starts it where it starts (issue #8549). A run handed over that is no page again has its
//! "started" feed entry marked pending, for the policy-run worker to write once (#13627).
//!
//! A direct page has no escalation to hand it to, and a test page must not walk on to its
//! policy's later levels: each is ended in Error, saying why, as Node always ended them. A run
//! that moved on since it was read is left as it is.
//!
//! The runs are read in id order, 500 at a time, while the job's deadline lasts.
//!
//! Not ported: the run's live Slack and Microsoft Teams message is not brought up to date as a
//! run is handed over (`OnCallPolicyRunMessage.refresh`); its next refresh shows it.

use crate::policy_runs::in_flight::{
    pages_again_in_flight, remember_started_feed, PageAgainClaim, StartedFeedKind,
    StartedFeedPending,
};
use crate::policy_runs::run_message::{
    refresh_on_call_policy_run_message_now, RunMessageConfig,
};
use crate::policy_runs::runs::{
    find_stuck_runs, hand_started_run_to_escalation, keep_page_again_start_if_missing,
    page_again_in_flight_of_run, StuckRun,
};
use crate::state::DomainError;
use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map};
use sqlx::PgPool;

/// The job this runs.
pub const TIMEOUT_STUCK_EXECUTIONS: &str = "OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions";

/// How long a run may take to start: five minutes.
const STUCK_AFTER_MINUTES: i64 = 5;

/// What a policy's run that could not be handed over is told, still Started
/// (`ON_CALL_POLICY_RUN_TIMED_OUT_MESSAGE`).
pub const ON_CALL_POLICY_RUN_TIMED_OUT_MESSAGE: &str = "Policy Execution timed out.";

/// What a policy's run that could not be handed over is told, still Scheduled
/// (`ON_CALL_POLICY_RUN_NEVER_STARTED_MESSAGE`).
pub const ON_CALL_POLICY_RUN_NEVER_STARTED_MESSAGE: &str =
    "Policy Execution never started (stuck in Scheduled) and was timed out.";

/// What a direct page still Started is told (`ON_CALL_DIRECT_PAGE_TIMED_OUT_MESSAGE`).
pub const ON_CALL_DIRECT_PAGE_TIMED_OUT_MESSAGE: &str = "Paging timed out.";

/// What a direct page still Scheduled is told (`ON_CALL_DIRECT_PAGE_NEVER_STARTED_MESSAGE`).
pub const ON_CALL_DIRECT_PAGE_NEVER_STARTED_MESSAGE: &str =
    "Paging never started and was timed out.";

/// Where a stuck run was left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StuckIn {
    /// It never started.
    Scheduled,
    /// It started and never got on.
    Started,
}

impl StuckIn {
    /// Node's word for the status.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scheduled => "Scheduled",
            Self::Started => "Started",
        }
    }

    /// What a run that is ended here is told: a direct page, or a policy's test page.
    fn ended_message(self, run: &StuckRun) -> &'static str {
        match (self, run.is_direct_page()) {
            (Self::Started, true) => ON_CALL_DIRECT_PAGE_TIMED_OUT_MESSAGE,
            (Self::Started, false) => ON_CALL_POLICY_RUN_TIMED_OUT_MESSAGE,
            (Self::Scheduled, true) => ON_CALL_DIRECT_PAGE_NEVER_STARTED_MESSAGE,
            (Self::Scheduled, false) => ON_CALL_POLICY_RUN_NEVER_STARTED_MESSAGE,
        }
    }
}

/// What became of a stuck run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settled {
    /// It was handed to its escalation.
    HandedOver,
    /// It was ended in Error: a direct page, or a test page.
    Ended,
    /// It moved on since it was read, and was left as it is.
    MovedOn,
}

/// What a tick of the job did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StuckRunsSettled {
    /// Runs handed to their escalation.
    pub handed_over: u64,
    /// Runs ended in Error: direct pages and test pages.
    pub ended: u64,
    /// Runs that moved on since they were read, left as they are.
    pub moved_on: u64,
}

impl StuckRunsSettled {
    /// Every stuck run the tick read and settled.
    pub fn total(&self) -> u64 {
        self.handed_over + self.ended + self.moved_on
    }
}

/// What the job reads and writes through: the primary database, the records' service (hooks
/// and all, for the runs it ends), and the shared cache.
#[derive(Clone, Copy)]
pub struct StuckRunsDeps<'a> {
    /// The primary database.
    pub pool: &'a PgPool,
    /// The records' service.
    pub service: &'a PgService,
    /// The shared cache (Valkey).
    pub cache: &'a dyn CacheBackend,
}

impl std::fmt::Debug for StuckRunsDeps<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StuckRunsDeps")
            .field("pool", self.pool)
            .field("service", self.service)
            .finish_non_exhaustive()
    }
}

/// One tick of the job at `now`, until `has_passed` says its deadline has passed.
pub async fn settle_stuck_runs(
    deps: StuckRunsDeps<'_>,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<StuckRunsSettled, DomainError> {
    let stuck_before = now - Duration::minutes(STUCK_AFTER_MINUTES);
    let mut claims: Option<Vec<(String, PageAgainClaim)>> = None;
    let mut settled = StuckRunsSettled::default();
    for stuck_in in [StuckIn::Started, StuckIn::Scheduled] {
        let mut after = None;
        while !has_passed() {
            let page = find_stuck_runs(deps.pool, stuck_in, stuck_before, after).await?;
            // A run that waited to page is stuck only five minutes after its paging started.
            let stuck = page
                .runs
                .iter()
                .filter(|run| stuck_in == StuckIn::Scheduled || run.started_before(stuck_before))
                .collect::<Vec<_>>();
            if !stuck.is_empty() && claims.is_none() {
                claims = Some(pages_again_in_flight(deps.cache).await);
            }
            for run in stuck {
                if has_passed() {
                    break;
                }
                let in_flight = claims.as_deref().unwrap_or_default();
                match settle(deps, run, stuck_in, in_flight, now).await? {
                    Settled::HandedOver => settled.handed_over += 1,
                    Settled::Ended => settled.ended += 1,
                    Settled::MovedOn => settled.moved_on += 1,
                }
            }
            match page.next_after {
                Some(last) => after = Some(last),
                None => break,
            }
        }
    }
    Ok(settled)
}

/// Settles one stuck run (`settleStuckRun`).
async fn settle(
    deps: StuckRunsDeps<'_>,
    run: &StuckRun,
    stuck_in: StuckIn,
    in_flight: &[(String, PageAgainClaim)],
    now: DateTime<Utc>,
) -> Result<Settled, DomainError> {
    if run.is_direct_page() || run.is_test_page() {
        end_in_error(deps.service, run, stuck_in.ended_message(run)).await?;
        let _ = refresh_on_call_policy_run_message_now(
            deps.pool,
            run.id,
            &RunMessageConfig::default(),
        )
        .await;
        return Ok(Settled::Ended);
    }
    let page_again = if in_flight.is_empty() {
        None
    } else {
        page_again_in_flight_of_run(deps.pool, run.id, in_flight).await
    };
    if let Some(claim) = &page_again {
        keep_page_again_start(deps, run, claim, now).await;
    }
    let due_at = run.paging_due_at();
    if !hand_started_run_to_escalation(deps.pool, run.id, due_at, stuck_in).await {
        return Ok(Settled::MovedOn);
    }
    let handed_over = format!(
        "On-call execution log {} was still {} five minutes after it started; handed to its escalation, which pages what its start did not.",
        run.id,
        stuck_in.as_str(),
    );
    tracing::warn!("{handed_over}");
    // A run whose start never finished may have missed its "started" feed entry (#13627).
    if page_again.is_none() {
        let pending = StartedFeedPending {
            kind: StartedFeedKind::Started,
            failed_tries: 0,
            since: Some(due_at),
            started_early_reason: None,
        };
        remember_started_feed(deps.cache, &run.id.to_string(), &pending).await;
    }
    let _ = refresh_on_call_policy_run_message_now(
        deps.pool,
        run.id,
        &RunMessageConfig::default(),
    )
    .await;
    Ok(Settled::HandedOver)
}

/// Keeps the start of a stuck page again whose process stopped before it kept it, from its page
/// again in flight, before it is handed over (`keepPageAgainStart`). One that cannot be kept is
/// handed over all the same.
async fn keep_page_again_start(
    deps: StuckRunsDeps<'_>,
    run: &StuckRun,
    claim: &PageAgainClaim,
    now: DateTime<Utc>,
) {
    let id = run.id;
    match keep_page_again_start_if_missing(deps.pool, deps.cache, id, claim, now).await {
        Ok(true) => {
            let kept = format!("On-call execution log {id}: its page again's process stopped before it kept its start; kept now, before it is handed over.");
            tracing::warn!("{kept}");
        }
        Ok(false) => {}
        Err(err) => {
            let not_kept = format!("Could not keep the start of the page again of on-call execution log {id}; handed over from its policy's first level.");
            tracing::error!("{not_kept} {err}");
        }
    }
}

/// Ends a run that cannot be handed over in Error, saying why, through its service as Node
/// writes it (`updateOneById`, as OneUptime).
async fn end_in_error(
    service: &PgService,
    run: &StuckRun,
    status_message: &str,
) -> Result<(), DomainError> {
    let table = table("OnCallDutyPolicyExecutionLog")?;
    let mut data = Map::new();
    data.insert("status".into(), json!("Error"));
    data.insert("statusMessage".into(), json!(status_message));
    service
        .update_one_by_id(table, run.id, data, None, &InteractionProps::root())
        .await?;
    Ok(())
}

/// The table `name`, as the schema has it.
fn table(name: &str) -> Result<&'static PgTableDescriptor, DomainError> {
    find_table(name)
        .ok_or_else(|| DomainError::Internal(format!("The schema has no table {name}.")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_the_schema_does_not_have_is_an_internal_error() {
        assert!(matches!(
            table("Nowhere"),
            Err(DomainError::Internal(message)) if message == "The schema has no table Nowhere."
        ));
        assert!(table("OnCallDutyPolicyExecutionLog").is_ok());
    }
}
