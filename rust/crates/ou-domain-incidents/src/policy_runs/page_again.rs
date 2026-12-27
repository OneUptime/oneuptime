//! `OnCallDutyPolicyExecutionLog:PageAgainAfterAcknowledgementTimeout` (`#14051`, Node's
//! `Workers/Jobs/OnCallDutyPolicyExecutionLog/PageAgainAfterAcknowledgementTimeout.ts` and
//! `Common/Server/Utils/OnCall/OnCallAcknowledgementTimeout.ts`).
//!
//! When a policy sets `acknowledgementTimeoutInMinutes`, an acknowledged incident/alert/episode
//! that has not been resolved within that window is paged about again:
//! - Recovers stale Valkey [`PageAgainClaim`] entries first (`settle_pages_again_in_flight`),
//!   giving back the clock when a prior worker crashed before writing the new page-again run;
//! - Atomically claims each due run's clock (`WHERE "_id" = $1 AND "acknowledgementTimeoutStartedAt" = $2`)
//!   while keeping the [`PageAgainClaim`] in Valkey so two workers never double-page;
//! - Enforces [`ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN`] (5) and stops the clock if the
//!   record is resolved/deleted/unacknowledged or the policy is archived/disabled;
//! - Creates a new `OnCallDutyPolicyExecutionLog` with incremented `pageAgainNumber`, pages the
//!   acknowledger and whoever is currently on call at the policy's escalation rule via
//!   [`EscalationEngine`] + [`NotificationDispatcher`], clears the Valkey claim, and refreshes the
//!   new run's live Slack / Microsoft Teams message.

use crate::escalation::EscalationEngine;
use crate::paging_feed::run_text::page_again_status_message;
use crate::paging_feed::RunFeedNews;
use crate::pg::pg_err;
use crate::policy_runs::acknowledgement_clocks::read_acknowledger;
use crate::policy_runs::execute_pending::{
    read_record_lifecycle_state, record_advance_outcome, ExecutePendingDeps, PendingRecordKind,
    PendingRunsExecuted, RecordLifecycleState,
};
use crate::policy_runs::in_flight::{
    forget_level_in_flight, forget_page_again_claim, keep_level_in_flight, keep_page_again_claim,
    pages_again_in_flight, PageAgainClaim, PageAgainInFlight,
};
use crate::policy_runs::run_message::RunMessageConfig;
use crate::policy_runs::runs::keep_page_again_start_if_missing;
use crate::state::{DomainError, NotificationDispatcher, OnCallStore, RunningClock};
use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::announce_insert;
use ou_delivery_ledger::timing::{self, PageStartMoment};
use ou_runtime::app_metrics::notification::PageStartKind;
use ou_runtime::job_failures::one_failed;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

/// Catalog job name (`OnCallDutyPolicyExecutionLog:PageAgainAfterAcknowledgementTimeout`).
pub const PAGE_AGAIN_AFTER_ACK_TIMEOUT: &str =
    "OnCallDutyPolicyExecutionLog:PageAgainAfterAcknowledgementTimeout";

/// How long a page again that is due waits for the database to say who acknowledged its record,
/// before it goes out without them.
const ACKNOWLEDGER_READ_WITHIN_MINUTES: i64 = 5;

/// Shortest allowed acknowledgement timeout (`MIN_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES`).
pub const MIN_ACK_TIMEOUT_MINUTES: i64 = 5;

/// Longest allowed acknowledgement timeout (`MAX_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES`).
pub const MAX_ACK_TIMEOUT_MINUTES: i64 = 1440;

/// Maximum number of page-again reminders per `(record, policy)` (`ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN`).
pub const ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN: i64 = 5;

/// Age after which an uncompleted Valkey `PageAgainClaim` is considered abandoned by a crashed worker.
const STALE_CLAIM_AFTER_MINUTES: i64 = 5;

/// Slack between worker clock and DB `createdAt` when matching an orphaned page-again run.
const PAGE_AGAIN_WRITTEN_SLACK_SECS: i64 = 30;

/// Clamps a policy's `acknowledgementTimeoutInMinutes` as Node's
/// `getOnCallAcknowledgementTimeoutInMinutes` does (`None` when disabled / `<= 0`).
pub fn clamp_ack_timeout_minutes(raw: Option<i32>) -> Option<i64> {
    let mins = i64::from(raw?);
    if mins <= 0 {
        return None;
    }
    Some(mins.clamp(MIN_ACK_TIMEOUT_MINUTES, MAX_ACK_TIMEOUT_MINUTES))
}

/// Dependencies for [`page_again_after_ack_timeout`].
#[derive(Clone)]
pub struct PageAgainDeps<'a> {
    /// Primary PostgreSQL pool.
    pub pool: &'a PgPool,
    /// Shared cache (Valkey) holding `OnCallPageAgainClaimsInFlight` & `OnCallLevelsInFlight`.
    pub cache: &'a dyn CacheBackend,
    /// On-call store backed by PostgreSQL.
    pub oncall_store: Arc<dyn OnCallStore>,
    /// Notification dispatcher for person paging.
    pub dispatcher: Arc<dyn NotificationDispatcher>,
    /// Configuration for refreshing kept Slack / Teams live run messages.
    pub run_message_config: &'a RunMessageConfig,
}

impl std::fmt::Debug for PageAgainDeps<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PageAgainDeps")
            .field("run_message_config", self.run_message_config)
            .finish_non_exhaustive()
    }
}

/// Summary of one tick of `PageAgainAfterAcknowledgementTimeout`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PageAgainTickReport {
    /// New page-again runs created and paged.
    pub paged_again: u64,
    /// Clocks cleanly stopped (record resolved/deleted/unacknowledged, policy archived/disabled,
    /// or max pages-again limit reached).
    pub stopped: u64,
    /// Clocks not due yet, already paging, or claimed by another worker.
    pub skipped: u64,
    /// Stale Valkey claims recovered (clock restored or orphan run handed over).
    pub recovered_claims: u64,
    /// Clocks whose page-again attempt failed (clock restored when no run was created).
    pub failed: u64,
}

impl PageAgainTickReport {
    /// Total records acted on (paged again + stopped).
    pub fn processed(&self) -> u64 {
        self.paged_again + self.stopped
    }
}

#[derive(Debug)]
struct ClockRunRow {
    id: Uuid,
    project_id: Uuid,
    on_call_duty_policy_id: Option<Uuid>,
    clock_started_at: DateTime<Utc>,
    acknowledged_by_user_id: Option<Uuid>,
    last_executed_rule_id: Option<Uuid>,
    user_notification_event_type: String,
    is_observer_page: bool,
    policy_timeout_mins: Option<i32>,
    policy_updated_at: Option<DateTime<Utc>>,
    policy_is_archived: bool,
    policy_exists: bool,
    record: Option<(PendingRecordKind, Uuid)>,
}

/// Recovers stale `PageAgainClaim` entries left in Valkey by a process that stopped between
/// stopping the acknowledgement clock and finishing the new page-again run (`settlePagesAgainInFlight`,
/// Node issues `#8549` & `#8514`). One that cannot be settled now is tried at the next tick.
pub async fn settle_pages_again_in_flight(
    pool: &PgPool,
    cache: &dyn CacheBackend,
    now: DateTime<Utc>,
) -> u64 {
    let claims = pages_again_in_flight(cache).await;
    let mut recovered = 0u64;

    for (orig_run_id_str, claim) in claims {
        if (now - claim.claimed_at) < Duration::minutes(STALE_CLAIM_AFTER_MINUTES) {
            continue;
        }
        let Ok(orig_run_id) = Uuid::parse_str(&orig_run_id_str) else {
            forget_page_again_claim(cache, &orig_run_id_str).await;
            continue;
        };

        match settle_claim(pool, cache, orig_run_id, &claim, now).await {
            Ok(()) => {
                forget_page_again_claim(cache, &orig_run_id_str).await;
                recovered += 1;
            }
            Err(error) => {
                tracing::error!(run_id = %orig_run_id, %error, "Could not settle the page again in flight of an on-call run; tried again at the next tick");
                one_failed("on-call runs", &error);
            }
        }
    }

    recovered
}

/// Settles what a stopped process left of the page again `claim`, about the run `run_id`: when
/// its run was written, its start is kept for whoever starts it; when none was, the run's clock
/// is given back, and this tick pages again.
async fn settle_claim(
    pool: &PgPool,
    cache: &dyn CacheBackend,
    run_id: Uuid,
    claim: &PageAgainClaim,
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    let kept_id = claim.page_again_run_id.as_deref();
    let written = match kept_id.and_then(|id| Uuid::parse_str(id).ok()) {
        Some(id) => Some(id),
        // It may have been written right before the process stopped.
        None => find_matching_page_again_run(pool, run_id, claim).await?,
    };
    match written {
        Some(id) => {
            keep_page_again_start_if_missing(pool, cache, id, claim, now).await?;
        }
        None => {
            restore_ack_timeout_clock(pool, run_id, claim.clock_started_at).await?;
        }
    }
    Ok(())
}

/// Runs one tick of `OnCallDutyPolicyExecutionLog:PageAgainAfterAcknowledgementTimeout` at `now`.
pub async fn page_again_after_ack_timeout(
    deps: PageAgainDeps<'_>,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<PageAgainTickReport, DomainError> {
    let mut report = PageAgainTickReport {
        recovered_claims: settle_pages_again_in_flight(deps.pool, deps.cache, now).await,
        ..PageAgainTickReport::default()
    };

    if has_passed() {
        return Ok(report);
    }

    let runs = fetch_running_clocks(deps.pool).await?;
    for run in runs {
        if has_passed() {
            break;
        }
        process_clock_run(&deps, &run, now, &mut report).await;
    }

    Ok(report)
}

async fn fetch_running_clocks(pool: &PgPool) -> Result<Vec<ClockRunRow>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT e."_id", e."projectId", e."onCallDutyPolicyId",
                  e."acknowledgementTimeoutStartedAt",
                  e."acknowledgedByUserId",
                  e."lastExecutedEscalationRuleId",
                  COALESCE(e."userNotificationEventType", 'Incident Created') AS event_type,
                  COALESCE(e."isObserverPage", false) AS is_observer_page,
                  p."acknowledgementTimeoutInMinutes",
                  p."updatedAt" AS policy_updated_at,
                  COALESCE(p."isArchived", false) AS policy_is_archived,
                  (p."_id" IS NOT NULL) AS policy_exists,
                  e."triggeredByIncidentId",
                  e."triggeredByAlertId",
                  e."triggeredByIncidentEpisodeId",
                  e."triggeredByAlertEpisodeId"
           FROM "OnCallDutyPolicyExecutionLog" e
           LEFT JOIN "OnCallDutyPolicy" p ON p."_id" = e."onCallDutyPolicyId" AND p."deletedAt" IS NULL
           WHERE e."deletedAt" IS NULL
             AND e."acknowledgementTimeoutStartedAt" IS NOT NULL
           ORDER BY e."_id" ASC"#,
    )
    .fetch_all(pool)
    .await
    .map_err(pg_err("page_again_after_ack_timeout"))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut record = None;
        for (col, kind) in [
            ("triggeredByIncidentId", PendingRecordKind::Incident),
            ("triggeredByAlertId", PendingRecordKind::Alert),
            (
                "triggeredByIncidentEpisodeId",
                PendingRecordKind::IncidentEpisode,
            ),
            ("triggeredByAlertEpisodeId", PendingRecordKind::AlertEpisode),
        ] {
            if let Some(rid) = row
                .try_get::<Option<Uuid>, _>(col)
                .map_err(pg_err("page_again_after_ack_timeout"))?
            {
                record = Some((kind, rid));
                break;
            }
        }
        out.push(ClockRunRow {
            id: row
                .try_get("_id")
                .map_err(pg_err("page_again_after_ack_timeout"))?,
            project_id: row
                .try_get("projectId")
                .map_err(pg_err("page_again_after_ack_timeout"))?,
            on_call_duty_policy_id: row
                .try_get("onCallDutyPolicyId")
                .map_err(pg_err("page_again_after_ack_timeout"))?,
            clock_started_at: row
                .try_get("acknowledgementTimeoutStartedAt")
                .map_err(pg_err("page_again_after_ack_timeout"))?,
            acknowledged_by_user_id: row
                .try_get("acknowledgedByUserId")
                .map_err(pg_err("page_again_after_ack_timeout"))?,
            last_executed_rule_id: row
                .try_get("lastExecutedEscalationRuleId")
                .map_err(pg_err("page_again_after_ack_timeout"))?,
            user_notification_event_type: row
                .try_get("event_type")
                .map_err(pg_err("page_again_after_ack_timeout"))?,
            is_observer_page: row
                .try_get("is_observer_page")
                .map_err(pg_err("page_again_after_ack_timeout"))?,
            policy_timeout_mins: row
                .try_get("acknowledgementTimeoutInMinutes")
                .map_err(pg_err("page_again_after_ack_timeout"))?,
            policy_updated_at: row
                .try_get("policy_updated_at")
                .map_err(pg_err("page_again_after_ack_timeout"))?,
            policy_is_archived: row
                .try_get("policy_is_archived")
                .map_err(pg_err("page_again_after_ack_timeout"))?,
            policy_exists: row
                .try_get("policy_exists")
                .map_err(pg_err("page_again_after_ack_timeout"))?,
            record,
        });
    }
    Ok(out)
}

async fn stop_clock_and_count(pool: &PgPool, run: &ClockRunRow, report: &mut PageAgainTickReport) {
    match stop_ack_timeout_clock(pool, run.id, run.clock_started_at).await {
        Ok(true) => report.stopped += 1,
        Ok(false) => report.skipped += 1,
        Err(err) => {
            tracing::error!(
                run_id = %run.id,
                error = %err,
                "Failed stopping acknowledgement timeout clock"
            );
            one_failed("on-call runs", &err);
            report.failed += 1;
        }
    }
}

async fn process_clock_run(
    deps: &PageAgainDeps<'_>,
    run: &ClockRunRow,
    now: DateTime<Utc>,
    report: &mut PageAgainTickReport,
) {
    let Some(policy_id) = run.on_call_duty_policy_id else {
        stop_clock_and_count(deps.pool, run, report).await;
        return;
    };
    let Some((record_kind, record_id)) = run.record else {
        stop_clock_and_count(deps.pool, run, report).await;
        return;
    };

    // Policy deleted, archived, observer page, or timeout switched off -> stop clock.
    let timeout_mins = if !run.policy_exists || run.policy_is_archived || run.is_observer_page {
        None
    } else {
        clamp_ack_timeout_minutes(run.policy_timeout_mins)
    };
    let Some(minutes) = timeout_mins else {
        stop_clock_and_count(deps.pool, run, report).await;
        return;
    };

    // Check record state: only acknowledged (and NOT resolved / deleted / open) records page again.
    match read_record_lifecycle_state(deps.pool, run.project_id, record_kind, record_id).await {
        Ok(RecordLifecycleState::Acknowledged) => {}
        Ok(
            RecordLifecycleState::Deleted
            | RecordLifecycleState::Resolved
            | RecordLifecycleState::Open,
        ) => {
            stop_clock_and_count(deps.pool, run, report).await;
            return;
        }
        Err(err) => {
            tracing::error!(run_id = %run.id, error = %err, "Failed reading record state for page-again clock");
            one_failed("on-call runs", &err);
            report.failed += 1;
            return;
        }
    }

    // Check whether timeout has elapsed.
    let ran_out_at = run.clock_started_at + Duration::minutes(minutes);
    if now < ran_out_at {
        report.skipped += 1;
        return;
    }
    // `getOnCallPageAgainDueAt`: if the policy was changed after the clock ran out (e.g. its
    // timeout was shortened), the page again was due from the change, not before it existed.
    let due_at = match run.policy_updated_at {
        Some(changed_at) if changed_at > ran_out_at => changed_at,
        _ => ran_out_at,
    };

    // Check max page-again cap per `(policy, record)`.
    let pages_again_so_far = match count_pages_again(deps.pool, policy_id, record_kind, record_id)
        .await
    {
        Ok(n) => n,
        Err(err) => {
            tracing::error!(run_id = %run.id, error = %err, "Failed counting prior page-again runs");
            one_failed("on-call runs", &err);
            report.failed += 1;
            return;
        }
    };
    if pages_again_so_far >= ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN {
        stop_clock_and_count(deps.pool, run, report).await;
        return;
    }

    // If a run for this `(policy, record)` is already actively paging, do not double-page.
    match has_active_paging_run(deps.pool, policy_id, record_kind, record_id).await {
        Ok(true) => {
            report.skipped += 1;
            return;
        }
        Ok(false) => {}
        Err(err) => {
            tracing::error!(run_id = %run.id, error = %err, "Failed checking active runs for page-again");
            one_failed("on-call runs", &err);
            report.failed += 1;
            return;
        }
    }

    let due = DuePageAgain {
        policy_id,
        record_kind,
        record_id,
        number: i32::try_from(pages_again_so_far + 1).unwrap_or(i32::MAX),
        minutes,
        due_at,
    };
    page_again(deps, run, due, now, report).await;
}

/// A page again whose clock ran out.
#[derive(Clone, Copy)]
struct DuePageAgain {
    policy_id: Uuid,
    record_kind: PendingRecordKind,
    record_id: Uuid,
    /// Which of the policy's pages again about the record.
    number: i32,
    /// The timeout that ran out.
    minutes: i64,
    /// When it did.
    due_at: DateTime<Utc>,
}

/// Pages again (`startPageAgain`): stops the clock of `run`, writes a run of its own, says so in
/// the record's feed, and pages whoever acknowledged the record, then the level that was paging
/// as they did.
async fn page_again(
    deps: &PageAgainDeps<'_>,
    run: &ClockRunRow,
    due: DuePageAgain,
    now: DateTime<Utc>,
    report: &mut PageAgainTickReport,
) {
    let DuePageAgain {
        record_kind,
        record_id,
        number,
        minutes,
        due_at,
        ..
    } = due;
    // Whoever answered a page of the run, or else whoever moved the record to an acknowledged
    // state: in the Dashboard or the app, in a chat.
    let acknowledged_by_user_id = match run.acknowledged_by_user_id {
        Some(user_id) => Some(user_id),
        None => {
            match read_acknowledger(deps.pool, run.project_id, record_kind, record_id).await {
                Ok(user_id) => user_id,
                // Its clock goes on: the next tick asks again, and pages them first.
                Err(err) if now - due_at < Duration::minutes(ACKNOWLEDGER_READ_WITHIN_MINUTES) => {
                    tracing::error!(run_id = %run.id, error = %err, "Could not read who acknowledged the record of an on-call run; it pages again at the next tick");
                    one_failed("on-call runs", &err);
                    report.failed += 1;
                    return;
                }
                Err(err) => {
                    tracing::error!(run_id = %run.id, error = %err, "Could not read who acknowledged the record of an on-call run; paging again without them");
                    None
                }
            }
        }
    };
    let orig_id_str = run.id.to_string();
    let mut claim = PageAgainClaim {
        claimed_at: now,
        clock_started_at: run.clock_started_at,
        page_again_number: f64::from(number),
        start_at_rule_id: run.last_executed_rule_id.map(|u| u.to_string()),
        acknowledged_by_user_id: acknowledged_by_user_id.map(|u| u.to_string()),
        minutes: minutes as f64,
        due_at,
        page_again_run_id: None,
    };

    // Step 1: Record claim in Valkey BEFORE stopping the DB clock (exact Node order, #8549).
    keep_page_again_claim(deps.cache, &orig_id_str, &claim).await;

    // Step 2: Atomically stop the clock in PostgreSQL (CAS on expected clock_started_at).
    match stop_ack_timeout_clock(deps.pool, run.id, run.clock_started_at).await {
        Ok(true) => {}
        Ok(false) => {
            forget_page_again_claim(deps.cache, &orig_id_str).await;
            report.skipped += 1;
            return;
        }
        // The claim stays: a clock that did stop is given back as the claim is settled.
        Err(err) => {
            tracing::error!(run_id = %run.id, error = %err, "Failed stopping acknowledgement timeout clock");
            one_failed("on-call runs", &err);
            report.failed += 1;
            return;
        }
    }

    // Step 3: Create the new page-again run row in PostgreSQL. Its start is kept before it, for
    // whoever finds the run without a level to start it from there (#8514).
    let new_run_id = Uuid::new_v4();
    let new_run_id_str = new_run_id.to_string();
    let start = claim.start_in_flight(now);
    keep_level_in_flight(deps.cache, &new_run_id_str, &start).await;
    if let Err(err) = insert_page_again_run(deps.pool, new_run_id, run, due, now).await {
        tracing::error!(run_id = %run.id, error = %err, "Failed inserting page-again execution log");
        one_failed("on-call runs", &err);
        forget_level_in_flight(deps.cache, &new_run_id_str).await;
        // Give back the clock since no new run was written (#8514). While that fails too, the
        // claim stays, and a later tick gives it back.
        match restore_ack_timeout_clock(deps.pool, run.id, run.clock_started_at).await {
            Ok(_) => forget_page_again_claim(deps.cache, &orig_id_str).await,
            Err(restore_err) => {
                tracing::error!(
                    run_id = %run.id,
                    error = %restore_err,
                    "Failed restoring acknowledgement timeout clock after page-again insert error"
                );
            }
        }
        report.failed += 1;
        return;
    }

    // Step 4: Record the created run ID on the Valkey claim before paging responders,
    // and tell the record's feed why the policy is paging again (`getRunPagedAgainMarkdown`).
    claim.page_again_run_id = Some(new_run_id_str.clone());
    keep_page_again_claim(deps.cache, &orig_id_str, &claim).await;

    deps.oncall_store
        .tell_run_feed(
            &new_run_id_str,
            RunFeedNews::PagedAgain {
                page_again_number: i64::from(number),
                minutes,
                acknowledged_by_user_id,
            },
        )
        .await;

    // Step 5: Page. A start that fails is tried again by the job that moves runs on.
    let page_start = PageStartMoment {
        started_at: timing::get_due_moment(Some(due_at), now),
        start: PageStartKind::PageStarted,
    };
    let engine = EscalationEngine::new(
        Arc::clone(&deps.oncall_store),
        Arc::clone(&deps.dispatcher),
        Arc::new(RunningClock::set_to(now)),
    );
    let page_again = PageAgainInFlight {
        start_at_rule_id: claim.start_at_rule_id.clone(),
        acknowledged_by_user_id: claim.acknowledged_by_user_id.clone(),
        minutes: claim.minutes,
    };
    let started = timing::run_in_page_start(
        page_start,
        engine.start_page_again(&new_run_id_str, &page_again, Some(deps.cache)),
    )
    .await;
    forget_page_again_claim(deps.cache, &orig_id_str).await;
    if started.is_ok() {
        report.paged_again += 1;
    } else {
        report.failed += 1;
    }
    let runs = ExecutePendingDeps {
        pool: deps.pool,
        cache: deps.cache,
        oncall_store: Arc::clone(&deps.oncall_store),
        dispatcher: Arc::clone(&deps.dispatcher),
        run_message_config: deps.run_message_config,
    };
    record_advance_outcome(
        &runs,
        (new_run_id, Some(record_kind.noun())),
        &start,
        now,
        started,
        &mut PendingRunsExecuted::default(),
    )
    .await;
}

async fn stop_ack_timeout_clock(
    pool: &PgPool,
    run_id: Uuid,
    expected_started_at: DateTime<Utc>,
) -> Result<bool, DomainError> {
    let res = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "acknowledgementTimeoutStartedAt" = NULL,
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND "acknowledgementTimeoutStartedAt" = $2"#,
    )
    .bind(run_id)
    .bind(expected_started_at)
    .execute(pool)
    .await
    .map_err(pg_err("page_again_after_ack_timeout"))?;
    Ok(res.rows_affected() > 0)
}

async fn restore_ack_timeout_clock(
    pool: &PgPool,
    run_id: Uuid,
    started_at: DateTime<Utc>,
) -> Result<bool, DomainError> {
    let res = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "acknowledgementTimeoutStartedAt" = $2,
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND "acknowledgementTimeoutStartedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(started_at)
    .execute(pool)
    .await
    .map_err(pg_err("page_again_after_ack_timeout"))?;
    Ok(res.rows_affected() > 0)
}

async fn count_pages_again(
    pool: &PgPool,
    policy_id: Uuid,
    kind: PendingRecordKind,
    record_id: Uuid,
) -> Result<i64, DomainError> {
    let col = kind.run_column();
    let sql = format!(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog"
           WHERE "deletedAt" IS NULL
             AND "onCallDutyPolicyId" = $1
             AND "{col}" = $2
             AND COALESCE("pageAgainNumber", 0) > 0"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(policy_id)
        .bind(record_id)
        .fetch_one(pool)
        .await
        .map_err(pg_err("page_again_after_ack_timeout"))
}

async fn has_active_paging_run(
    pool: &PgPool,
    policy_id: Uuid,
    kind: PendingRecordKind,
    record_id: Uuid,
) -> Result<bool, DomainError> {
    let col = kind.run_column();
    let sql = format!(
        r#"SELECT EXISTS(
               SELECT 1 FROM "OnCallDutyPolicyExecutionLog"
               WHERE "deletedAt" IS NULL
                 AND "onCallDutyPolicyId" = $1
                 AND "{col}" = $2
                 AND "status" IN ('Scheduled', 'Started', 'Executing')
           )"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(policy_id)
        .bind(record_id)
        .fetch_one(pool)
        .await
        .map_err(pg_err("page_again_after_ack_timeout"))
}

async fn insert_page_again_run(
    pool: &PgPool,
    new_run_id: Uuid,
    orig: &ClockRunRow,
    due: DuePageAgain,
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    let col = due.record_kind.run_column();
    let sql = format!(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "status", "statusMessage",
               "userNotificationEventType", "pageAgainNumber",
               "onCallPolicyExecutionRepeatCount", "executeNextEscalationRuleInMinutes",
               "version", "createdByActorType", "createdAt", "updatedAt", "{col}"
           ) VALUES (
               $1, $2, $3, 'Executing', $4,
               $5, $6,
               1, 0,
               1, 'System', $7, $7, $8
           )"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(new_run_id)
        .bind(orig.project_id)
        .bind(due.policy_id)
        .bind(page_again_status_message(
            i64::from(due.number),
            due.minutes,
        ))
        .bind(&orig.user_notification_event_type)
        .bind(due.number)
        .bind(now)
        .bind(due.record_id)
        .execute(pool)
        .await
        .map_err(pg_err("page_again_after_ack_timeout"))?;
    announce_insert("OnCallDutyPolicyExecutionLog", &[new_run_id]).await;
    Ok(())
}

async fn find_matching_page_again_run(
    pool: &PgPool,
    orig_run_id: Uuid,
    claim: &PageAgainClaim,
) -> Result<Option<Uuid>, DomainError> {
    let orig = sqlx::query(
        r#"SELECT "onCallDutyPolicyId", "triggeredByIncidentId", "triggeredByAlertId",
                  "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(orig_run_id)
    .fetch_optional(pool)
    .await
    .map_err(pg_err("page_again_after_ack_timeout"))?;

    let Some(orig) = orig else {
        return Ok(None);
    };
    let Some(policy_id): Option<Uuid> = orig
        .try_get("onCallDutyPolicyId")
        .map_err(pg_err("page_again_after_ack_timeout"))?
    else {
        return Ok(None);
    };
    let mut record = None;
    for (col, kind) in [
        ("triggeredByIncidentId", PendingRecordKind::Incident),
        ("triggeredByAlertId", PendingRecordKind::Alert),
        (
            "triggeredByIncidentEpisodeId",
            PendingRecordKind::IncidentEpisode,
        ),
        ("triggeredByAlertEpisodeId", PendingRecordKind::AlertEpisode),
    ] {
        if let Some(rid) = orig
            .try_get::<Option<Uuid>, _>(col)
            .map_err(pg_err("page_again_after_ack_timeout"))?
        {
            record = Some((kind, rid));
            break;
        }
    }
    let Some((kind, record_id)) = record else {
        return Ok(None);
    };
    let col = kind.run_column();
    let min_created = claim.claimed_at - Duration::seconds(PAGE_AGAIN_WRITTEN_SLACK_SECS);
    let page_num = claim.page_again_number.trunc() as i32;
    let sql = format!(
        r#"SELECT "_id" FROM "OnCallDutyPolicyExecutionLog"
           WHERE "deletedAt" IS NULL
             AND "onCallDutyPolicyId" = $1
             AND "{col}" = $2
             AND "pageAgainNumber" = $3
             AND "createdAt" >= $4
           ORDER BY "createdAt" DESC LIMIT 1"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(policy_id)
        .bind(record_id)
        .bind(page_num)
        .bind(min_created)
        .fetch_optional(pool)
        .await
        .map_err(pg_err("page_again_after_ack_timeout"))
}
