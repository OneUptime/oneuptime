//! The reads and writes of policy runs (`OnCallDutyPolicyExecutionLog`) the run jobs make
//! straight to the table, as Node's `OnCallDutyPolicyExecutionLogService` makes them: its finds
//! as OneUptime (`isRoot`, soft-deleted runs left out), and its conditional updates through the
//! repository, which bump the run's version and `updatedAt` as TypeORM does.

use crate::policy_runs::in_flight::{
    keep_level_in_flight, level_in_flight, LevelInFlight, PageAgainClaim, PageAgainInFlight,
    PageStart, PAGE_STARTED,
};
use crate::policy_runs::stuck::StuckIn;
use crate::state::DomainError;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The runs read at a time (`BATCH_SIZE`).
const BATCH_SIZE: usize = 500;

/// How long before its claim a page again's run may say it was written: the claim's moment is
/// the worker's clock, the run's the database's (`PAGE_AGAIN_WRITTEN_SLACK_MS`).
const PAGE_AGAIN_WRITTEN_SLACK_MS: i64 = 30 * 1000;

/// The event type of a test page (`UserNotificationEventType.TestPage`).
const TEST_PAGE_EVENT_TYPE: &str = "Test Page";

/// A run the stuck-run job reads, with what its `select` names.
#[derive(Debug, Clone, PartialEq)]
pub struct StuckRun {
    /// The run.
    pub id: Uuid,
    /// When it was written.
    pub created_at: DateTime<Utc>,
    /// Its policy; none for a direct page.
    pub on_call_duty_policy_id: Option<Uuid>,
    /// When a run that waited to page started paging. Read for a run still Started only, as
    /// Node's job reads it.
    pub paging_starts_at: Option<DateTime<Utc>>,
    /// What it pages about (`userNotificationEventType`).
    pub user_notification_event_type: Option<String>,
}

impl StuckRun {
    /// Whether it pages people directly, with no policy to escalate (`isOnCallDirectPage`).
    pub fn is_direct_page(&self) -> bool {
        self.on_call_duty_policy_id.is_none()
    }

    /// Whether it is a test page (`isOnCallTestPage`).
    pub fn is_test_page(&self) -> bool {
        self.user_notification_event_type.as_deref() == Some(TEST_PAGE_EVENT_TYPE)
    }

    /// When its page was due: when its paging started, or when it was written
    /// (`getPagingDueAt`).
    pub fn paging_due_at(&self) -> DateTime<Utc> {
        self.paging_starts_at.unwrap_or(self.created_at)
    }

    /// Whether it began starting before `before`: when it was written, or, for a run that waited
    /// to page, when its paging started (`isStartedLongerThan`).
    pub fn started_before(&self, before: DateTime<Utc>) -> bool {
        self.paging_starts_at.is_none_or(|at| at < before)
    }
}

/// A page of the runs still `stuck_in`, written before `before`.
#[derive(Debug, Clone, PartialEq)]
pub struct StuckRunsPage {
    /// The runs, in id order.
    pub runs: Vec<StuckRun>,
    /// The id the next page starts after; none when this was the last.
    pub next_after: Option<Uuid>,
}

/// The runs still `stuck_in`, written before `before`, after the id `after`, 500 at a time in
/// id order (the job's `findAllBy`).
pub async fn find_stuck_runs(
    pool: &PgPool,
    stuck_in: StuckIn,
    before: DateTime<Utc>,
    after: Option<Uuid>,
) -> Result<StuckRunsPage, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "createdAt", "onCallDutyPolicyId", "pagingStartsAt",
                  "userNotificationEventType"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "deletedAt" IS NULL AND "status" = $1 AND "createdAt" < $2
             AND ($3::uuid IS NULL OR "_id" > $3)
           ORDER BY "_id" ASC
           LIMIT 500"#,
    )
    .bind(stuck_in.as_str())
    .bind(before)
    .bind(after)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    let runs = rows
        .iter()
        .map(|row| {
            Ok(StuckRun {
                id: row.try_get("_id")?,
                created_at: row.try_get("createdAt")?,
                on_call_duty_policy_id: row.try_get("onCallDutyPolicyId")?,
                paging_starts_at: match stuck_in {
                    StuckIn::Started => row.try_get("pagingStartsAt")?,
                    StuckIn::Scheduled => None,
                },
                user_notification_event_type: row.try_get("userNotificationEventType")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(failed)?;
    let next_after = match runs.last() {
        Some(last) if runs.len() == BATCH_SIZE => Some(last.id),
        _ => None,
    };
    Ok(StuckRunsPage { runs, next_after })
}

/// Hands a run whose start failed to its escalation (`handStartedRunToEscalation`): from its
/// first rule at once, due at `due_at`, when no rule was recorded on it; else on from the rule
/// recorded. Only a run still `stuck_in` is handed over. Whether it was; a run that cannot be
/// handed over stays where it was, and is never an error.
pub async fn hand_started_run_to_escalation(
    pool: &PgPool,
    run_id: Uuid,
    due_at: DateTime<Utc>,
    stuck_in: StuckIn,
) -> bool {
    match hand_over(pool, run_id, due_at, stuck_in).await {
        Ok(handed_over) => handed_over,
        Err(err) => {
            let message = format!("Could not hand on-call execution log {run_id} to its escalation after its start failed.");
            tracing::error!("{message} {err}");
            false
        }
    }
}

/// The two conditional updates of [`hand_started_run_to_escalation`].
async fn hand_over(
    pool: &PgPool,
    run_id: Uuid,
    due_at: DateTime<Utc>,
    stuck_in: StuckIn,
) -> Result<bool, sqlx::Error> {
    let from_first_rule = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Executing', "lastEscalationRuleExecutedAt" = $2,
               "executeNextEscalationRuleInMinutes" = 0,
               "version" = "version" + 1, "updatedAt" = CURRENT_TIMESTAMP
           WHERE "_id" = $1 AND "status" = $3 AND "lastExecutedEscalationRuleId" IS NULL
             AND "lastEscalationRuleExecutedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(due_at)
    .bind(stuck_in.as_str())
    .execute(pool)
    .await?;
    if from_first_rule.rows_affected() > 0 {
        return Ok(true);
    }
    let from_its_rule = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Executing', "version" = "version" + 1,
               "updatedAt" = CURRENT_TIMESTAMP
           WHERE "_id" = $1 AND "status" = $2"#,
    )
    .bind(run_id)
    .bind(stuck_in.as_str())
    .execute(pool)
    .await?;
    Ok(from_its_rule.rows_affected() > 0)
}

/// The kind of record a run pages about (`OnCallTimeoutRecordKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunRecordKind {
    /// An incident.
    Incident,
    /// An alert.
    Alert,
    /// An incident episode.
    IncidentEpisode,
    /// An alert episode.
    AlertEpisode,
}

/// A run, as a page again in flight is matched to it (`RUN_RECORD_SELECT`).
#[derive(Debug, Clone, PartialEq)]
struct RunOfRecord {
    created_at: DateTime<Utc>,
    page_again_number: Option<i32>,
    on_call_duty_policy_id: Option<Uuid>,
    record: Option<(RunRecordKind, Uuid)>,
}

impl RunOfRecord {
    /// Whether it is the page again `claim` wrote: its number, written once it was claimed
    /// (`isPageAgainOfClaim`).
    fn is_page_again_of(&self, claim: &PageAgainClaim) -> bool {
        let number = self.page_again_number.unwrap_or(0);
        number > 0
            && f64::from(number) == claim.page_again_number
            && self.created_at.timestamp_millis()
                >= claim.claimed_at.timestamp_millis() - PAGE_AGAIN_WRITTEN_SLACK_MS
    }
}

/// The run `id` as a page again in flight is matched to it, or `None` when it is gone; what
/// failed, in words, when it cannot be read.
async fn run_of_record(pool: &PgPool, id: Uuid) -> Result<Option<RunOfRecord>, String> {
    read_run_of_record(pool, id)
        .await
        .map_err(|err| err.to_string())
}

/// [`run_of_record`]'s read.
async fn read_run_of_record(pool: &PgPool, id: Uuid) -> Result<Option<RunOfRecord>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "createdAt", "pageAgainNumber", "onCallDutyPolicyId", "triggeredByIncidentId",
                  "triggeredByAlertId", "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    // The kind of record a run pages about, in Node's order (`getRunRecord`).
    let mut record = None;
    for (column, kind) in [
        ("triggeredByIncidentId", RunRecordKind::Incident),
        ("triggeredByAlertId", RunRecordKind::Alert),
        (
            "triggeredByIncidentEpisodeId",
            RunRecordKind::IncidentEpisode,
        ),
        ("triggeredByAlertEpisodeId", RunRecordKind::AlertEpisode),
    ] {
        if let Some(id) = row.try_get::<Option<Uuid>, _>(column)? {
            record = Some((kind, id));
            break;
        }
    }
    Ok(Some(RunOfRecord {
        created_at: row.try_get("createdAt")?,
        page_again_number: row.try_get("pageAgainNumber")?,
        on_call_duty_policy_id: row.try_get("onCallDutyPolicyId")?,
        record,
    }))
}

/// The page again in flight of a stuck run (`findPageAgainInFlightOfRun`, issues #8549 and
/// #8590): found by its run's id, or, its process stopped before it kept that id, as the page
/// again its claim wrote: a run of the same record and policy, with its number, written once it
/// was claimed. `None` for none, and when it cannot be read.
pub async fn page_again_in_flight_of_run(
    pool: &PgPool,
    run_id: Uuid,
    claims: &[(String, PageAgainClaim)],
) -> Option<PageAgainClaim> {
    let id = run_id.to_string();
    if let Some((_, claim)) = claims
        .iter()
        .find(|(_, claim)| claim.page_again_run_id.as_deref() == Some(id.as_str()))
    {
        return Some(claim.clone());
    }
    let without_run_id = claims
        .iter()
        .filter(|(_, claim)| claim.page_again_run_id.is_none())
        .collect::<Vec<_>>();
    if without_run_id.is_empty() {
        return None;
    }
    match claim_that_wrote(pool, run_id, &without_run_id).await {
        Ok(claim) => claim,
        Err(err) => {
            let message = format!("Could not read the page again in flight of on-call execution log {run_id}; it is handed over as any stuck run is.");
            tracing::error!("{message} {err}");
            None
        }
    }
}

/// The claim of `claims` whose page again the run `run_id` is.
async fn claim_that_wrote(
    pool: &PgPool,
    run_id: Uuid,
    claims: &[&(String, PageAgainClaim)],
) -> Result<Option<PageAgainClaim>, String> {
    let run = run_of_record(pool, run_id).await?;
    let Some((run, record, policy)) = run.and_then(|run| {
        let record = run.record?;
        let policy = run.on_call_duty_policy_id?;
        Some((run, record, policy))
    }) else {
        return Ok(None);
    };
    for (paged_run_id, claim) in claims.iter().map(|entry| (&entry.0, &entry.1)) {
        if !run.is_page_again_of(claim) {
            continue;
        }
        // The run whose clock the page again stopped: the same record, of the same policy.
        let paged_id = Uuid::parse_str(paged_run_id)
            .map_err(|_| format!("\"{paged_run_id}\" is not a run's id"))?;
        let paged = run_of_record(pool, paged_id).await?;
        if paged.is_some_and(|paged| {
            paged.on_call_duty_policy_id == Some(policy) && paged.record == Some(record)
        }) {
            return Ok(Some(claim.clone()));
        }
    }
    Ok(None)
}

/// A page's start due at `due_at`, never after `now` (`OnCallPageTiming.getDueMoment`).
fn due_moment(due_at: DateTime<Utc>, now: DateTime<Utc>) -> DateTime<Utc> {
    due_at.min(now)
}

/// Keeps the start of a page again whose run was written, and whose process stopped before it
/// kept its start (`keepPageAgainStartIfMissing`, issue #8549): only for a run still starting -
/// no rule recorded, Scheduled or Started - with no level in flight kept already. Whether it was
/// kept; an error when the database cannot be read, or Valkey did not take the start.
pub async fn keep_page_again_start_if_missing(
    pool: &PgPool,
    cache: &dyn CacheBackend,
    run_id: Uuid,
    claim: &PageAgainClaim,
    now: DateTime<Utc>,
) -> Result<bool, DomainError> {
    let row = sqlx::query(
        r#"SELECT "status", "lastExecutedEscalationRuleId", "lastExecutedEscalationRuleOrder"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let Some(row) = row else {
        return Ok(false);
    };
    let status: Option<String> = row.try_get("status").map_err(failed)?;
    let rule: Option<Uuid> = row
        .try_get("lastExecutedEscalationRuleId")
        .map_err(failed)?;
    let place: Option<i32> = row
        .try_get("lastExecutedEscalationRuleOrder")
        .map_err(failed)?;
    let starting = matches!(status.as_deref(), Some("Scheduled" | "Started"));
    // A run that started a level has its rule, or its place, recorded (`hasOnCallRunStartedALevel`).
    if !starting || rule.is_some() || place.is_some() {
        return Ok(false);
    }
    let id = run_id.to_string();
    if level_in_flight(cache, &id).await.is_some() {
        return Ok(false);
    }
    let level = LevelInFlight {
        rule_id: claim.start_at_rule_id.clone().unwrap_or_default(),
        started_at: now,
        heartbeat_at: now,
        stopped: true,
        first_user_ids: claim.acknowledged_by_user_id.iter().cloned().collect(),
        scheduled_send: None,
        page_start: Some(PageStart {
            started_at: due_moment(claim.due_at, now),
            start: PAGE_STARTED.to_string(),
        }),
        page_again: Some(PageAgainInFlight {
            start_at_rule_id: claim.start_at_rule_id.clone(),
            acknowledged_by_user_id: claim.acknowledged_by_user_id.clone(),
            minutes: claim.minutes,
        }),
    };
    keep_level_in_flight(cache, &id, &level).await;
    // Kept only once Valkey has it: else the page-again tick tries again at its next.
    if level_in_flight(cache, &id).await.is_none() {
        return Err(DomainError::ServiceUnavailable(format!(
            "Could not keep the start of the page again of on-call execution log {id}."
        )));
    }
    Ok(true)
}

/// A read or write of the runs that failed.
fn failed(err: sqlx::Error) -> DomainError {
    tracing::error!(error = %err, "on-call runs: the database could not be read or written");
    DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
}
