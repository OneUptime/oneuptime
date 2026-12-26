//! Moving a run on at once from a level whose every page was reported undelivered (Node's
//! `Utils/OnCall/OnCallUndeliveredLevel.ts` and `Types/OnCallDutyPolicy/
//! OnCallUndeliveredLevel.ts`, #12945).
//!
//! A level waits its "Escalate after" for the people it paged to acknowledge. When a text is
//! reported undelivered, a call failed or an email bounced, and no page of the level can reach
//! anybody any more, there is nobody to wait for: the run moves on to its next level, and the
//! level says so in its line.
//!
//! Only on what is certain, since paging is what wakes somebody up:
//!
//! - every person's page at the level is done (Completed, or ended in Error) and was not
//!   answered; every notification of those pages ended undelivered, at least one of them, or
//!   did not go out yet and waits for its next try - never the stuck check's verdict, which a
//!   send that finishes late writes over;
//! - the level reached somebody as it paged: one that did not moved on at once already;
//! - the run is still on that level, in the same pass, has finished paging it, and its wait
//!   has not run out;
//! - a later level is left in the pass: the last one waits out its wait, so the policy never
//!   starts again, or ends, sooner;
//! - nobody has the record: it is neither acknowledged, nor resolved, nor gone.
//!
//! Anything that cannot be read leaves the run to wait out its level. Looking again is safe to
//! repeat: the move is claimed, so it is made once.

use crate::escalation::{
    EscalationEngine, LevelWait, NotDeliveredLevel, PAGING_LEVEL_MESSAGE_START,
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
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

/// How long before a level's start, by the run's clock, one of its pages may have been written
/// by the database's (`ON_CALL_LEVEL_START_SLACK_MS`).
const LEVEL_START_SLACK: Duration = Duration::seconds(30);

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
/// level reached somebody as it paged (`isOnCallLevelNotDelivered`).
fn is_level_not_delivered(pages: &[LevelPage]) -> bool {
    let any_reported = pages
        .iter()
        .flat_map(|page| &page.notifications)
        .any(Notification::is_not_delivered);
    let reached_somebody = pages
        .iter()
        .filter_map(|page| page.line_status.as_deref())
        .any(|line| !line.is_empty() && line != "Skipped" && line != "Error");
    pages.iter().all(LevelPage::is_not_delivered) && any_reported && reached_somebody
}

/// A level one of whose pages changed: its run, and when the newest page read of it was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PagedLevel {
    run_id: Uuid,
    rule_id: Uuid,
    paged_at: DateTime<Utc>,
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

    /// Looks again at the levels of these people's pages (`UserOnCallLog`) and moves on each
    /// run none of whose level's pages was delivered (`OnCallUndeliveredLevel.check`). Returns
    /// how many it moved. Never fails: what cannot be read leaves its run as it is.
    pub async fn check(&self, page_ids: &[Uuid], now: DateTime<Utc>) -> u64 {
        let levels = match self.levels_of(page_ids).await {
            Ok(levels) => levels,
            Err(err) => {
                tracing::error!(error = %err, "Could not read the on-call pages whose levels were to be looked at again; their runs wait out their levels");
                return 0;
            }
        };
        let mut moved = 0;
        for level in levels {
            match self.check_level(level, now).await {
                Ok(true) => moved += 1,
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(run_id = %level.run_id, rule_id = %level.rule_id, error = %err, "Could not look at whether the pages of an on-call level were delivered; its run waits out the level");
                }
            }
        }
        moved
    }

    /// The levels of those of `page_ids` that can reach their person no more, once each, with
    /// the newest of the pages read on it (`readPagesNotDelivered`).
    async fn levels_of(&self, page_ids: &[Uuid]) -> Result<Vec<PagedLevel>, sqlx::Error> {
        type PageRow = (Uuid, Uuid, Uuid, DateTime<Utc>, String, bool);
        let mut pages: Vec<PageRow> = sqlx::query_as(
            r#"SELECT "_id", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyEscalationRuleId",
                      "createdAt", COALESCE("status", ''), "acknowledgedAt" IS NOT NULL
               FROM "UserOnCallLog"
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
                 AND "onCallDutyPolicyExecutionLogId" IS NOT NULL
                 AND "onCallDutyPolicyEscalationRuleId" IS NOT NULL
               ORDER BY "createdAt" DESC"#,
        )
        .bind(page_ids)
        .fetch_all(&self.pool)
        .await?;
        let as_page = |(_, _, _, _, status, is_acknowledged): &PageRow| LevelPage {
            status: status.clone(),
            is_acknowledged: *is_acknowledged,
            ..LevelPage::default()
        };
        // Done and not answered, before its notifications are read.
        pages.retain(|page| as_page(page).is_done());
        let ids: Vec<Uuid> = pages.iter().map(|page| page.0).collect();
        let Some(mut notifications) = self.notifications_of(&ids).await? else {
            return Ok(Vec::new());
        };
        let mut levels: Vec<PagedLevel> = Vec::new();
        for page in &pages {
            let (id, run_id, rule_id, paged_at, ..) = *page;
            let level_page = LevelPage {
                notifications: notifications.remove(&id).unwrap_or_default(),
                ..as_page(page)
            };
            let is_known = levels
                .iter()
                .any(|level| level.run_id == run_id && level.rule_id == rule_id);
            if level_page.is_not_delivered() && !is_known {
                levels.push(PagedLevel {
                    run_id,
                    rule_id,
                    paged_at,
                });
            }
        }
        Ok(levels)
    }

    /// The notifications of these pages, by page; `None` when not all of them could be read: one
    /// not read may be one that arrived (`readNotificationsOf`).
    async fn notifications_of(
        &self,
        page_ids: &[Uuid],
    ) -> Result<Option<HashMap<Uuid, Vec<Notification>>>, sqlx::Error> {
        if page_ids.is_empty() {
            return Ok(Some(HashMap::new()));
        }
        let rows: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
            r#"SELECT "userNotificationLogId", COALESCE("status", ''), "statusMessage"
               FROM "UserOnCallLogTimeline"
               WHERE "userNotificationLogId" = ANY($1) AND "deletedAt" IS NULL
               LIMIT $2"#,
        )
        .bind(page_ids)
        .bind(READ_LIMIT)
        .fetch_all(&self.pool)
        .await?;
        if is_past_limit(rows.len()) {
            return Ok(None);
        }
        let mut by_page: HashMap<Uuid, Vec<Notification>> = HashMap::new();
        for (page, status, status_message) in rows {
            by_page.entry(page).or_default().push(Notification {
                status,
                status_message,
            });
        }
        Ok(Some(by_page))
    }

    /// The pages of the level the run is on, in this pass: every person's written since it
    /// started (`readLevelPages`). Empty when there are none, or not all could be read.
    async fn pages_since(
        &self,
        level: PagedLevel,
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
        .bind(level.run_id)
        .bind(level.rule_id)
        .bind(since)
        .bind(READ_LIMIT)
        .fetch_all(&self.pool)
        .await?;
        if is_past_limit(rows.len()) {
            return Ok(Vec::new());
        }
        let ids: Vec<Uuid> = rows.iter().map(|row| row.0).collect();
        let Some(mut notifications) = self.notifications_of(&ids).await? else {
            return Ok(Vec::new());
        };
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

    /// One run, at the level of one of its pages: moved on at once when every page of that level
    /// was reported undelivered and all else holds (`checkLevel`). Whether it was.
    async fn check_level(
        &self,
        level: PagedLevel,
        now: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let Some(run) = read_run(&self.pool, level.run_id).await? else {
            return Ok(false);
        };
        let Some((since, wait_ends_at)) = level_wait(&run, level, now) else {
            return Ok(false);
        };
        let pages = self
            .pages_since(level, since)
            .await
            .map_err(|err| DomainError::ServiceUnavailable(err.to_string()))?;
        if !is_level_not_delivered(&pages) {
            return Ok(false);
        }
        let run_id = level.run_id.to_string();
        if level_in_flight(self.cache.as_ref(), &run_id)
            .await
            .is_some()
            || move_on_in_flight(self.cache.as_ref(), &run_id)
                .await
                .is_some()
        {
            return Ok(false);
        }
        // Somebody has the record, or it is gone: the run stops at its next tick. Read last.
        let Some((kind, record_id)) = run.record else {
            return Ok(false);
        };
        let record =
            read_record_lifecycle_state(&self.pool, run.project_id, kind, record_id).await?;
        if record != RecordLifecycleState::Open {
            return Ok(false);
        }
        let outcome = self
            .engine
            .advance_from_undelivered(
                &run_id,
                &NotDeliveredLevel {
                    rule_id: level.rule_id.to_string(),
                    wait_ends_at,
                },
            )
            .await?;
        if !outcome.claimed {
            return Ok(false);
        }
        tracing::info!(%run_id, rule_id = %level.rule_id, "No page of an on-call level was delivered; its run moved on at once");
        refresh_in_background(&self.pool, &self.run_messages, level.run_id);
        Ok(true)
    }
}

fn is_past_limit(read: usize) -> bool {
    i64::try_from(read).unwrap_or(i64::MAX) >= READ_LIMIT
}

/// When the pages of the level the run is on were written from - its start, less the clocks'
/// slack - and when its wait runs out; `None` for a run that does not move on when its level's
/// pages are not delivered (`movesOnWhenNotDelivered`), for a page of another level or an
/// earlier pass, and once the wait ran out (`getLevelPagesSince`).
fn level_wait(
    run: &PendingRunRow,
    level: PagedLevel,
    now: DateTime<Utc>,
) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let pages_a_policy = run.on_call_duty_policy_id.is_some()
        && !run.is_test_page
        && !run.is_observer_page
        && run.page_again_number == 0;
    let is_paging = run.status == "Executing"
        && !run.is_acknowledged
        && !run.status_message.starts_with(PAGING_LEVEL_MESSAGE_START);
    if !pages_a_policy || !is_paging || run.last_executed_rule_id != Some(level.rule_id) {
        return None;
    }
    let started_at = run.last_rule_executed_at?;
    let since = started_at - LEVEL_START_SLACK;
    let wait = LevelWait::new(started_at, run.execute_next_in_minutes);
    (level.paged_at >= since && !wait.is_over_at(now)).then_some((since, wait.ends_at()))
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
            levels.check(&page_ids, Utc::now()).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
