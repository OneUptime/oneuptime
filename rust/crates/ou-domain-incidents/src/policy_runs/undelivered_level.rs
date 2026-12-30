//! Moving a run on at once from a level whose every page was reported undelivered (Node's
//! `Utils/OnCall/OnCallUndeliveredLevel.ts` and `Types/OnCallDutyPolicy/
//! OnCallUndeliveredLevel.ts`, #12945).
//!
//! A level waits its "Escalate after" for the people it paged to acknowledge. When none of its
//! pages can reach anybody any more - each message was refused as it was sent, waits for its next
//! try, or was reported undelivered - there is nobody to wait for: the run moves on to its next
//! level, and the level says so in its line.
//!
//! Only on what is certain, since paging is what wakes somebody up:
//!
//! - every person's page at the level is done (Completed, or ended in Error) and was not
//!   answered; every notification of those pages ended undelivered, at least one of them, or
//!   did not go out yet and waits for its next try, by itself or in a summary - never the stuck
//!   check's verdict, which a send that finishes late writes over, nor one that is held until its
//!   summary is due. Whoever escalated their page has left the level to the others, and counts
//!   neither way;
//! - the level reached somebody as it paged: one that did not moved on at once already;
//! - the run is still on that level, in the same pass, has finished paging it, and its wait
//!   has not run out;
//! - a later level is left in the pass: the last one waits out its wait, so the policy never
//!   starts again, or ends, sooner;
//! - nobody has the record: it is neither acknowledged, nor resolved, nor gone.
//!
//! Whoever writes that a message did not go out looks at its level right after
//! ([`UndeliveredLevels`]). The job that moves runs on looks every minute at what they missed
//! ([`undelivered_level_of`]). Looking again is safe to repeat: the move is claimed, so it is made
//! once.

use crate::escalation::{
    EscalationEngine, LevelWait, NotDeliveredLevel, RunPlace, NOBODY_LATER_PAGED_MESSAGE,
    PAGING_LEVEL_MESSAGE_START,
};
use crate::live_notifications::waits_for_its_next_try;
use crate::policy_runs::execute_pending::{
    read_record_lifecycle_state, read_run, PendingRunRow, RecordLifecycleState,
};
use crate::policy_runs::in_flight::{level_in_flight, move_on_in_flight};
use crate::policy_runs::run_message::{refresh_in_background, RunMessageConfig};
use crate::state::{DomainError, NotificationDispatcher, OnCallStore, SystemClock};
use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use ou_notifications::held_messages::is_summary_not_sent_yet;
use ou_runtime::job_failures::one_failed;
use ou_runtime::job_places::WaitsOutside;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// How long before a level's start, by the run's clock, one of its pages may have been written
/// by the database's (`ON_CALL_LEVEL_START_SLACK_MS`).
const LEVEL_START_SLACK: Duration = Duration::seconds(30);

/// The waits between looks at a level that is still being paged: a message can be refused before
/// its level has paged everybody, and only then is it known whether anybody is left to reach.
const WAITS_WHILE_PAGED: [StdDuration; 3] = [
    StdDuration::from_secs(1),
    StdDuration::from_secs(3),
    StdDuration::from_secs(6),
];

/// The most rows one read takes; more cannot say that nothing arrived.
const READ_LIMIT: i64 = 10_000;

/// What the stuck check writes on a notification no result came back for
/// (`getStuckNotificationStatusMessage`), around its minutes.
const STUCK_START: &str = "Sending did not finish within ";
const STUCK_END: &str = " minutes, so this notification may not have been sent.";

/// One notification of a person's page, as it stands (`OnCallLevelNotification`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Notification {
    status: String,
    status_message: Option<String>,
}

impl Notification {
    /// Whether it did not reach the person (`isOnCallNotificationNotDelivered`): an Error that is
    /// not the stuck check's verdict, or one that did not go out so far and is tried again. A
    /// level does not wait for a provider that is away.
    fn is_not_delivered(&self) -> bool {
        let line = self.status_message.as_deref();
        (self.status == "Error" && !is_stuck_verdict(line))
            || waits_for_its_next_try(Some(&self.status), line)
            || is_summary_not_sent_yet(&self.status, line)
    }
}

/// Whether a notification's line is the stuck check's (`readStuckNotificationMinutes`).
pub(crate) fn is_stuck_verdict(message: Option<&str>) -> bool {
    message
        .unwrap_or_default()
        .trim()
        .strip_prefix(STUCK_START)
        .and_then(|rest| rest.strip_suffix(STUCK_END))
        .is_some_and(|minutes| !minutes.is_empty() && minutes.bytes().all(|b| b.is_ascii_digit()))
}

/// One person's page at a level, with its notifications (`OnCallLevelPage`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct LevelPage {
    status: String,
    is_acknowledged: bool,
    /// What the person's line on the run's timeline says of it; none when it has none.
    line_status: Option<String>,
    notifications: Vec<Notification>,
}

impl LevelPage {
    /// Whether whoever pages the person is at it: what it sent is not all it sends.
    fn is_starting(&self) -> bool {
        matches!(self.status.as_str(), "Scheduled" | "Started")
    }

    /// Whether its person escalated it: they do not wait for it any more, and nobody waits for
    /// them.
    fn is_escalated(&self) -> bool {
        self.status == "Passed On"
    }

    /// Whether the page has sent all it is going to, and nobody answered it.
    fn is_done(&self) -> bool {
        !self.is_acknowledged && matches!(self.status.as_str(), "Completed" | "Error")
    }

    /// Whether it can reach its person no more (`isOnCallPageNotDelivered`). A notification
    /// that never went out reached nobody, and was reported as nothing.
    fn is_not_delivered(&self) -> bool {
        self.is_done()
            && self
                .notifications
                .iter()
                .all(|sent| sent.status == "Skipped" || sent.is_not_delivered())
    }
}

/// Whether no page of a level can reach anybody any more, one was reported undelivered, and the
/// level reached somebody as it paged (`isOnCallLevelNotDelivered`). Whoever escalated is not
/// waited for.
fn is_level_not_delivered(pages: &[LevelPage]) -> bool {
    let waited_for = || pages.iter().filter(|page| !page.is_escalated());
    let any_reported = waited_for()
        .flat_map(|page| &page.notifications)
        .any(Notification::is_not_delivered);
    let reached_somebody = pages
        .iter()
        .filter_map(|page| page.line_status.as_deref())
        .any(|line| !line.is_empty() && line != "Skipped" && line != "Error");
    waited_for().all(LevelPage::is_not_delivered) && any_reported && reached_somebody
}

/// What a look at the level a run is on found.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Look {
    /// The run waits: a page of the level may still reach somebody, or the run is not to move on.
    Waits,
    /// Somebody is paging the level, or moves the run on: it is to be looked at again.
    IsPaged,
    /// Nobody is left there whom a page can reach.
    NotDelivered(NotDeliveredLevel),
}

/// What looks at an on-call run's level again when one of its pages may have stopped being able
/// to reach anybody, and moves the run on.
pub struct UndeliveredLevels {
    pool: PgPool,
    cache: Arc<dyn CacheBackend>,
    engine: EscalationEngine,
    run_messages: RunMessageConfig,
}

impl std::fmt::Debug for UndeliveredLevels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UndeliveredLevels").finish_non_exhaustive()
    }
}

impl UndeliveredLevels {
    /// One paging through `dispatcher` over `oncall_store`, reading the levels in flight from
    /// `cache` and drawing the runs' chat messages again with `run_messages`.
    pub fn new(
        pool: PgPool,
        cache: Arc<dyn CacheBackend>,
        oncall_store: Arc<dyn OnCallStore>,
        dispatcher: Arc<dyn NotificationDispatcher>,
        run_messages: RunMessageConfig,
    ) -> Self {
        Self {
            pool,
            engine: EscalationEngine::new(oncall_store, dispatcher, Arc::new(SystemClock))
                .with_cache(Arc::clone(&cache)),
            cache,
            run_messages,
        }
    }

    /// Looks again at the levels of these people's pages (`UserOnCallLog`), of those that have
    /// sent all they are going to and were not answered, and moves on each run none of whose
    /// level's pages was delivered (`OnCallUndeliveredLevel.check`). Never fails: what cannot be
    /// read leaves its run to the job that moves runs on.
    pub async fn check(&self, page_ids: &[Uuid]) {
        let runs: Result<Vec<Uuid>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT DISTINCT "onCallDutyPolicyExecutionLogId" FROM "UserOnCallLog"
               WHERE "_id" = ANY($1) AND "status" IN ('Completed', 'Error')
                 AND "acknowledgedAt" IS NULL AND "deletedAt" IS NULL
                 AND "onCallDutyPolicyExecutionLogId" IS NOT NULL
                 AND "onCallDutyPolicyEscalationRuleId" IS NOT NULL"#,
        )
        .bind(page_ids)
        .fetch_all(&self.pool)
        .await;
        match runs {
            Ok(runs) => self.check_runs(runs).await,
            Err(err) => {
                tracing::error!(error = %err, "Could not read the runs of on-call pages that were not delivered; the job that moves runs on looks at them");
            }
        }
    }

    /// Looks at the level each of these runs is on, and moves on those with nobody left there
    /// whom a page can reach. Again a little later while the level is still being paged.
    pub(crate) async fn check_runs(&self, mut runs: Vec<Uuid>) {
        let mut waits = WAITS_WHILE_PAGED.into_iter();
        loop {
            let mut still_paged = Vec::new();
            for run_id in runs {
                match self.check_run(run_id).await {
                    Ok(is_paged) => still_paged.extend(is_paged.then_some(run_id)),
                    Err(err) => {
                        tracing::error!(%run_id, error = %err, "Could not look at whether the pages of an on-call level were delivered; the job that moves runs on looks again");
                        one_failed("on-call runs", &err);
                    }
                }
            }
            match waits.next().filter(|_| !still_paged.is_empty()) {
                Some(wait) => tokio::time::sleep(wait).outside().await,
                None => return,
            }
            runs = still_paged;
        }
    }

    /// Whether the level the run is on is still being paged. Moves the run on when nobody is
    /// left there whom a page can reach.
    async fn check_run(&self, run_id: Uuid) -> Result<bool, DomainError> {
        let Some(run) = read_run(&self.pool, run_id).await? else {
            return Ok(false);
        };
        let level = match look_at_level(&self.pool, self.cache.as_ref(), &run, Utc::now()).await? {
            Look::Waits => return Ok(false),
            Look::IsPaged => return Ok(true),
            Look::NotDelivered(level) => level,
        };
        let moved = self
            .engine
            .advance_from_undelivered(&run_id.to_string(), &level, None)
            .await?;
        if moved.claimed {
            tracing::info!(%run_id, "No page of an on-call level was delivered; its run moved on at once");
            refresh_in_background(&self.pool, &self.run_messages, run_id);
        }
        Ok(false)
    }
}

/// The level `run` is on, when nobody is left there whom a page can reach: for the job that moves
/// runs on, which asks about each run that waits. None also when that cannot be read.
pub(crate) async fn undelivered_level_of(
    pool: &PgPool,
    cache: &dyn CacheBackend,
    run: &PendingRunRow,
    now: DateTime<Utc>,
) -> Option<NotDeliveredLevel> {
    match look_at_level(pool, cache, run, now).await {
        Ok(Look::NotDelivered(level)) => Some(level),
        Ok(Look::Waits | Look::IsPaged) => None,
        Err(err) => {
            tracing::error!(run_id = %run.id, error = %err, "Could not look at whether the pages of an on-call level were delivered; its run goes on waiting");
            None
        }
    }
}

/// Looks at the level `run` is on (`checkLevel`).
async fn look_at_level(
    pool: &PgPool,
    cache: &dyn CacheBackend,
    run: &PendingRunRow,
    now: DateTime<Utc>,
) -> Result<Look, DomainError> {
    let Some((rule_id, started_at)) = level_waited_for(run, now) else {
        return Ok(Look::Waits);
    };
    if run.status_message.starts_with(PAGING_LEVEL_MESSAGE_START) {
        return Ok(Look::IsPaged);
    }
    let pages = pages_since(pool, run.id, rule_id, started_at - LEVEL_START_SLACK)
        .await
        .map_err(|err| DomainError::ServiceUnavailable(err.to_string()))?;
    if pages.iter().any(LevelPage::is_starting) {
        return Ok(Look::IsPaged);
    }
    if !is_level_not_delivered(&pages) {
        return Ok(Look::Waits);
    }
    let run_id = run.id.to_string();
    if level_in_flight(cache, &run_id).await.is_some()
        || move_on_in_flight(cache, &run_id).await.is_some()
    {
        return Ok(Look::IsPaged);
    }
    // Somebody has the record, or it is gone: the run stops at its next tick. Read last.
    let Some((kind, record_id)) = run.record else {
        return Ok(Look::Waits);
    };
    let record = read_record_lifecycle_state(pool, run.project_id, kind, record_id).await?;
    if record != RecordLifecycleState::Open {
        return Ok(Look::Waits);
    }
    Ok(Look::NotDelivered(NotDeliveredLevel {
        place: RunPlace::taken((run.last_executed_rule_id, run.last_rule_executed_at)),
        is_escalated: pages.iter().any(LevelPage::is_escalated),
    }))
}

/// The level that `run` waits on, and since when: none for a run that does not move on when its
/// level's pages are not delivered (`movesOnWhenNotDelivered`), for one that has moved on from
/// there already and found nobody at a later level, and once the wait ran out.
fn level_waited_for(run: &PendingRunRow, now: DateTime<Utc>) -> Option<(Uuid, DateTime<Utc>)> {
    let pages_a_policy = run.on_call_duty_policy_id.is_some()
        && !run.is_test_page
        && !run.is_observer_page
        && run.page_again_number == 0;
    let is_paging = run.status == "Executing"
        && !run.is_acknowledged
        && run.status_message != NOBODY_LATER_PAGED_MESSAGE;
    let level = run.last_executed_rule_id.zip(run.last_rule_executed_at);
    level.filter(|(_, started_at)| {
        let wait = LevelWait::new(*started_at, run.execute_next_in_minutes);
        pages_a_policy && is_paging && !wait.is_over_at(now)
    })
}

/// The pages of the level `rule_id` of a run that were written `since`, in this pass: every
/// person's (`readLevelPages`). Empty when there are none, or not all could be read: one not read
/// may be one that arrived.
async fn pages_since(
    pool: &PgPool,
    run_id: Uuid,
    rule_id: Uuid,
    since: DateTime<Utc>,
) -> Result<Vec<LevelPage>, sqlx::Error> {
    let rows: Vec<(Uuid, String, bool, Option<String>)> = sqlx::query_as(
        r#"SELECT p."_id", COALESCE(p."status", ''), p."acknowledgedAt" IS NOT NULL, l."status"
           FROM "UserOnCallLog" p
           LEFT JOIN "OnCallDutyPolicyExecutionLogTimeline" l
             ON l."_id" = p."onCallDutyPolicyExecutionLogTimelineId" AND l."deletedAt" IS NULL
           WHERE p."onCallDutyPolicyExecutionLogId" = $1
             AND p."onCallDutyPolicyEscalationRuleId" = $2
             AND p."createdAt" >= $3 AND p."deletedAt" IS NULL
           LIMIT $4"#,
    )
    .bind(run_id)
    .bind(rule_id)
    .bind(since)
    .bind(READ_LIMIT)
    .fetch_all(pool)
    .await?;
    let ids: Vec<Uuid> = rows.iter().map(|row| row.0).collect();
    let sent: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "userNotificationLogId", COALESCE("status", ''), "statusMessage"
           FROM "UserOnCallLogTimeline"
           WHERE "userNotificationLogId" = ANY($1) AND "deletedAt" IS NULL
           LIMIT $2"#,
    )
    .bind(&ids)
    .bind(READ_LIMIT)
    .fetch_all(pool)
    .await?;
    if is_past_limit(rows.len()) || is_past_limit(sent.len()) {
        return Ok(Vec::new());
    }
    let mut notifications: HashMap<Uuid, Vec<Notification>> = HashMap::new();
    for (page, status, status_message) in sent {
        notifications.entry(page).or_default().push(Notification {
            status,
            status_message,
        });
    }
    Ok(rows
        .into_iter()
        .map(|(id, status, is_acknowledged, line_status)| LevelPage {
            status,
            is_acknowledged,
            line_status,
            notifications: notifications.remove(&id).unwrap_or_default(),
        })
        .collect())
}

fn is_past_limit(read: usize) -> bool {
    i64::try_from(read).unwrap_or(i64::MAX) >= READ_LIMIT
}

/// Where the app puts its [`UndeliveredLevels`] once it is built: the hooks that ask it are
/// registered before there is one.
#[derive(Debug, Clone, Default)]
pub struct UndeliveredLevelsRelay(Arc<OnceLock<Arc<UndeliveredLevels>>>);

impl UndeliveredLevelsRelay {
    /// Puts `levels` here; `false` when one was put here before, which stays.
    pub fn fill(&self, levels: Arc<UndeliveredLevels>) -> bool {
        self.0.set(levels).is_ok()
    }

    /// Looks at the levels of these people's pages again in the background
    /// (`checkInBackground`): returns at once, so a provider's callback and the worker sending
    /// a person's notifications wait for nothing. Without one, the runs wait out their levels.
    pub fn check_in_background(&self, page_ids: Vec<Uuid>) {
        let Some(levels) = self.0.get().filter(|_| !page_ids.is_empty()) else {
            return;
        };
        let levels = Arc::clone(levels);
        ou_runtime::requests::spawn(async move {
            levels.check(&page_ids).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_notifications::held_messages::{held_line, HeldBecame, LimitedChannel, HELD};

    fn sent(status: &str, status_message: Option<&str>) -> Notification {
        Notification {
            status: status.to_string(),
            status_message: status_message.map(str::to_string),
        }
    }

    fn page(status: &str, line: &str, notifications: Vec<Notification>) -> LevelPage {
        LevelPage {
            status: status.to_string(),
            is_acknowledged: false,
            line_status: Some(line.to_string()),
            notifications,
        }
    }

    #[test]
    fn a_level_is_undelivered_only_on_what_is_certain() {
        let refused = || sent("Error", Some("Delivery status: Undelivered."));
        let text_and_call = || page("Completed", "Notification Sent", vec![refused(), refused()]);
        assert!(is_level_not_delivered(&[text_and_call()]));
        assert!(is_level_not_delivered(&[
            text_and_call(),
            page("Error", "Error", vec![sent("Skipped", None)]),
        ]));
        // One that was held counts once its summary did not go out, not while it waits for it.
        let held = held_line(LimitedChannel::Sms, (10, 5), Utc::now());
        let not_sent_yet = HeldBecame::NotSentYet {
            due: Utc::now(),
            why: "Error sending SMS.",
        }
        .line(&held);
        let of_held = |line: &str| {
            let messages = vec![refused(), sent(HELD, Some(line))];
            page("Completed", "Notification Sent", messages)
        };
        assert!(is_level_not_delivered(&[of_held(&not_sent_yet)]));
        assert!(!is_level_not_delivered(&[of_held(&held)]));
        // Whoever escalated has left the level to the others.
        let escalated = || {
            page(
                "Passed On",
                "Passed On",
                vec![sent("Sent", None), refused()],
            )
        };
        assert!(is_level_not_delivered(&[text_and_call(), escalated()]));
        for may_reach in [
            page("Executing", "Notification Sent", vec![refused()]),
            page("Already Paged", "Already Paged", Vec::new()),
            page("Completed", "Notification Sent", vec![sent("Sent", None)]),
            page("Completed", "Notification Sent", vec![sent("Not Answered", None)]),
            // The stuck check's verdict: a send that finishes late writes over it.
            page(
                "Completed",
                "Notification Sent",
                vec![sent("Error", Some("Sending did not finish within 15 minutes, so this notification may not have been sent."))],
            ),
            LevelPage {
                is_acknowledged: true,
                ..text_and_call()
            },
        ] {
            assert!(!is_level_not_delivered(&[text_and_call(), may_reach.clone()]), "{may_reach:?}");
        }
        // Once everybody has escalated, the run moves on for that.
        assert!(!is_level_not_delivered(&[escalated()]));
        // Nothing was reported, or nobody was reached as the level paged: it moved on already.
        assert!(!is_level_not_delivered(&[page(
            "Completed",
            "Notification Sent",
            Vec::new()
        )]));
        assert!(!is_level_not_delivered(&[page(
            "Error",
            "Error",
            vec![refused()]
        )]));
        assert!(!is_level_not_delivered(&[]));
    }
}
