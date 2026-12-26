//! One run of a subscriber notification job: which rows wait, what each of them tells its
//! subscribers, and what became of it.

use super::added_pages::queue_again_for_added_pages;
use super::delivery::{record_of, Sender};
use super::delivery_record::{PageDelivery, Settlement, Stopped};
use super::feed_text::write_feed_entry;
use super::pages::{prepare_send, PreparedPage, PreparedSend};
use super::sending::{
    asks_for_everybody, claim, cut_short_message, forget, take, Claimed, News, Notification, Place,
    Progress, Said,
};
use super::skip_reasons::{is_in_first_state, is_over, reason_to_skip, skip_pending_row};
use super::turn::{Ended, Turn};
use super::*;
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::incident_custom_fields::IncidentCustomFields;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::ChannelDispatcher;
use chrono::{DateTime, Utc};
use futures::future::join_all;
use ou_cache::redis_semaphore::Semaphore;
use ou_db_pg::announce_update;
use ou_db_pg::heap_future::boxed;
use ou_markdown::description_for_visitors;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex as TokioMutex, Notify};
use uuid::Uuid;

/// How long a run goes on with a notification before the next one has its turn, and when it looks
/// and writes.
#[derive(Debug, Clone, Copy)]
pub(super) struct Pace {
    pub(super) turn: Duration,
    /// How often it looks for what else waits while something is sent.
    pub(super) looks_every: Duration,
    /// How often a turn writes down how far it has come.
    pub(super) keeps_every: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            turn: Duration::from_secs(60),
            looks_every: Duration::from_secs(5),
            keeps_every: Duration::from_millis(250),
        }
    }
}

/// How long before its job's time is up a run begins its last message, so that all of them end
/// in time: one to an endpoint that does not answer takes minutes.
const KEPT_FOR_THE_LAST_MESSAGES: Duration = Duration::from_secs(10 * 60);
/// The shortest turn a run begins: with less time left, the notification waits for the next run.
const SHORTEST_TURN: Duration = Duration::from_secs(30);
/// How long a run leaves alone what it could do nothing about.
const LEFT_ALONE: Duration = Duration::from_secs(30);
/// How often a run reads a notification again at once whose record was changed meanwhile.
const READ_AGAIN: u32 = 5;
/// How many turns in a row may tell nobody before the notification ends as failed.
const MAX_TRIES: i32 = 5;

/// Runs one of the 15 event/update/note/timeline/postmortem/announcement/maintenance
/// status page subscriber notification jobs (`#14049`): it sends what waits, and goes on with
/// what an earlier run did not finish (#18834). Several notifications are sent at once, up to
/// `SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT` of one project (`#14693`), and they
/// take turns, so that a large one holds up nobody else's.
pub async fn run_subscriber_notification_job(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    kind: SubscriberNotificationJobKind,
) -> Result<u64, HandlerError> {
    run_at_pace(deps, deadline, kind, Pace::default()).await
}

/// The same, at a pace of its own.
pub(super) async fn run_at_pace(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    kind: SubscriberNotificationJobKind,
    pace: Pace,
) -> Result<u64, HandlerError> {
    let run = Run::new(deps, deadline, kind, pace);
    skip_disabled_pending_rows(&deps.pool, kind, Utc::now()).await;
    let at_once = run.of_one_project.saturating_add(2).max(4);
    join_all((0..at_once).map(|_| run.work())).await;
    let Hands {
        processed, problem, ..
    } = run.hands.into_inner();
    problem.map_or(Ok(processed), Err)
}

/// One run of a job.
struct Run<'a> {
    deps: &'a ExecutorDeps,
    deadline: &'a JobDeadline,
    kind: SubscriberNotificationJobKind,
    pace: Pace,
    dispatcher: ChannelDispatcher,
    semaphore: Semaphore,
    /// How many notifications of one project are sent at once.
    of_one_project: usize,
    /// When the last message and the last turn may begin. `None` for a run without an end.
    last_message: Option<Instant>,
    last_turn: Option<Instant>,
    hands: Mutex<Hands>,
    /// Only one of the hands that have nothing to do looks for more.
    looks: TokioMutex<()>,
    has_free_hand: Notify,
}

/// What the hands of a run have to do with, and what they did.
#[derive(Default)]
struct Hands {
    /// The notifications that have their turn, with their projects.
    under_way: HashMap<Uuid, Uuid>,
    /// Those that are left alone until then.
    left_alone: HashMap<Uuid, Instant>,
    /// How often the record of a notification was changed after this run had read it.
    changed: HashMap<Uuid, u32>,
    processed: u64,
    /// The first one.
    problem: Option<HandlerError>,
}

/// A notification that waits for its turn.
struct Waiting {
    of: Notification,
    version: i32,
    /// It waits to be sent, for the first time or by Retry. Else it is under way.
    is_queued: bool,
    /// How it stands with the notification this one tells an update of.
    original: Option<String>,
    /// How far it has come.
    progress: Progress,
    /// It is to be sent to everybody again.
    starts_over: bool,
}

/// What became of a notification that had its turn.
enum Moved {
    /// It has ended.
    Ended,
    /// It waits for its next turn.
    On,
    /// Nothing: its record was changed after it was read.
    Changed,
    /// Nothing: it is not due yet, or another run has it.
    Not,
}

impl Hands {
    /// The notifications that are not to be read now, and the projects that have as many turns as
    /// one may have at once.
    fn taken(&mut self, of_one_project: usize) -> (Vec<Uuid>, Vec<Uuid>) {
        let now = Instant::now();
        self.left_alone.retain(|_, until| *until > now);
        let notifications = self.under_way.keys().chain(self.left_alone.keys());
        let mut turns: HashMap<Uuid, usize> = HashMap::new();
        for project in self.under_way.values() {
            *turns.entry(*project).or_default() += 1;
        }
        turns.retain(|_, turns| *turns >= of_one_project);
        (
            notifications.copied().collect(),
            turns.into_keys().collect(),
        )
    }

    /// Whether the notification, whose record was changed meanwhile, is read again at once. One
    /// that is changed again and again holds up no other.
    fn is_read_again(&mut self, id: Uuid) -> bool {
        let times = self.changed.entry(id).or_default();
        *times += 1;
        *times <= READ_AGAIN
    }
}

impl Waiting {
    /// What [`waiting_query`] read.
    fn of_row(meta: JobMetadata, row: &PgRow) -> Result<Self, sqlx::Error> {
        let status: String = row.try_get("status")?;
        let is_queued = status == "Pending";
        let progress: Option<Json<Progress>> = row.try_get("progress")?;
        let progress = progress.map(|Json(progress)| progress).unwrap_or_default();
        let message: Option<String> = row.try_get("message")?;
        // An incident names the pages that were told. Emptied, it asks for all of them again.
        let has_no_told_page: Option<bool> = row.try_get("hasNoToldPage")?;
        let is_emptied = has_no_told_page == Some(true) && progress.values().any(Place::is_told);
        let starts_over = is_queued && (is_emptied || asks_for_everybody(message.as_deref()));
        Ok(Self {
            of: Notification {
                meta,
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
            },
            version: row.try_get("version")?,
            is_queued,
            original: row.try_get("originalStatus")?,
            progress: if starts_over {
                Progress::default()
            } else {
                progress
            },
            starts_over,
        })
    }
}

impl<'a> Run<'a> {
    fn new(
        deps: &'a ExecutorDeps,
        deadline: &'a JobDeadline,
        kind: SubscriberNotificationJobKind,
        pace: Pace,
    ) -> Self {
        let left = deadline.remaining_ms(Utc::now()).map(Duration::from_millis);
        let messages = left.map(|left| left - KEPT_FOR_THE_LAST_MESSAGES.min(left / 2));
        let turns = left
            .zip(messages)
            .map(|(left, messages)| messages.saturating_sub(SHORTEST_TURN.min(left / 4)));
        let now = Instant::now();
        Self {
            deps,
            deadline,
            kind,
            pace,
            dispatcher: ChannelDispatcher::from_executor_deps(deps),
            semaphore: Semaphore::from_backend(deps.valkey.as_deref()),
            of_one_project: max_concurrent_sends_per_project_from_env(&deps.env),
            last_message: messages.map(|messages| now + messages),
            last_turn: turns.map(|turns| now + turns),
            hands: Mutex::default(),
            looks: TokioMutex::default(),
            has_free_hand: Notify::new(),
        }
    }

    /// Whether the run goes on beyond now, when `last` is the last moment for it.
    fn has_time(&self, last: Option<Instant>) -> bool {
        !self.deadline.has_passed()
            && !self.deps.is_stopping()
            && last.is_none_or(|last| Instant::now() < last)
    }

    /// Gives one notification after the other its turn, until there is no other.
    async fn work(&self) {
        while let Some(waiting) = self.next().await {
            let id = waiting.of.id;
            let moved = boxed(|| self.tell(waiting)).await;
            let mut hands = self.hands.lock();
            hands.under_way.remove(&id);
            let is_left_alone = match &moved {
                Ok(Moved::Ended | Moved::On) => false,
                Ok(Moved::Changed) => !hands.is_read_again(id),
                Ok(Moved::Not) | Err(_) => true,
            };
            if is_left_alone {
                hands.left_alone.insert(id, Instant::now() + LEFT_ALONE);
            }
            match moved {
                Ok(Moved::Ended) => hands.processed += 1,
                Ok(Moved::On | Moved::Changed | Moved::Not) => {}
                Err(error) => {
                    hands.problem.get_or_insert(error);
                }
            }
            drop(hands);
            self.has_free_hand.notify_one();
        }
    }

    /// The notification that has waited longest. While others are sent, it waits for one. `None`
    /// when nothing is left to send, and when the time is up.
    async fn next(&self) -> Option<Waiting> {
        let _looks = self.looks.lock().await;
        loop {
            if !self.has_time(self.last_turn) {
                return None;
            }
            match self.look().await {
                Ok(Some(waiting)) => {
                    let of = waiting.of;
                    self.hands.lock().under_way.insert(of.id, of.project_id);
                    return Some(waiting);
                }
                Ok(None) => {}
                Err(error) => {
                    self.hands.lock().problem.get_or_insert(error);
                    return None;
                }
            }
            if self.hands.lock().under_way.is_empty() {
                return None;
            }
            tokio::select! {
                () = self.has_free_hand.notified() => {}
                () = tokio::time::sleep(self.pace.looks_every) => {
                    skip_disabled_pending_rows(&self.deps.pool, self.kind, Utc::now()).await;
                }
            }
        }
    }

    /// Reads which notification has waited longest, of those that no hand has and whose project
    /// has not as many turns as it may have at once.
    async fn look(&self) -> Result<Option<Waiting>, HandlerError> {
        let meta = self.kind.meta();
        loop {
            let (in_hand, busy) = self.hands.lock().taken(self.of_one_project);
            let sql = waiting_query(self.kind);
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(meta.table)
                .bind(meta.status_col)
                .bind(in_hand)
                .bind(busy);
            if is_due(self.kind, "$5").is_some() {
                query = query.bind(Utc::now());
            }
            let row = query.fetch_optional(&self.deps.pool).await;
            let Some(row) = row.map_err(failed)? else {
                return Ok(None);
            };
            match Waiting::of_row(meta, &row) {
                Ok(waiting) => return Ok(Some(waiting)),
                // Perhaps a later release wrote how far it has come. It holds up no other.
                Err(error) => {
                    let id = row.try_get("_id").map_err(failed)?;
                    let mut hands = self.hands.lock();
                    hands.left_alone.insert(id, Instant::now() + LEFT_ALONE);
                    hands.problem.get_or_insert(failed(error));
                }
            }
        }
    }

    /// Gives a notification its turn.
    async fn tell(&self, waiting: Waiting) -> Result<Moved, HandlerError> {
        let (deps, kind, of) = (self.deps, self.kind, waiting.of);
        // Update-vs-Create coordination (Jobs #4, #8, #13, #16).
        if waiting.is_queued && waiting.original.as_deref() == Some("Pending") {
            let reason = "Subscribers have not been notified about the original post yet.";
            return self.skip(&waiting, reason).await;
        }

        // All that the message needs is read before the row is claimed: what cannot be read now is
        // read again by the next run, and nobody was sent anything.
        let now = Utc::now();
        let payload = load_event_payload(&deps.pool, kind, of.id, of.project_id, now).await;
        let Some(mut payload) = payload.map_err(failed)? else {
            // Hidden, private, unpublished postmortem, future or ended announcement, or zero
            // monitors.
            let reason = reason_to_skip(&deps.pool, kind, of.id, now).await;
            return match reason.map_err(failed)? {
                Some(reason) => self.skip(&waiting, reason).await,
                None => Ok(Moved::Not),
            };
        };
        // How far those have come is known better than whether they were told.
        let is_kept = |page: &String| {
            let page: Result<Uuid, _> = page.parse();
            page.is_ok_and(|page| waiting.progress.contains_key(&page))
        };
        payload.already_notified_pages.retain(|page| !is_kept(page));
        let prepared = prepare_send(deps, kind, &payload).await.map_err(failed)?;

        // Per-project fairness slot (`SubscriberNotificationRunLimit.takeProjectSlot`, #14693):
        // at most SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT notifications
        // of one project are sent at once; excess notifications stay Pending while other
        // projects proceed immediately.
        let (slots, job) = (&self.semaphore, kind.job_name());
        let slot = take_project_slot(slots, job, of.project_id, self.of_one_project).await;
        let ProjectSlotOutcome::Acquired(permit) = slot else {
            return Ok(Moved::Not);
        };
        let moved = self.send(&waiting, &payload, &prepared).await;
        release_project_slot(slots, permit, job, of.project_id).await;
        moved
    }

    /// Ends a notification that has nothing to tell now, for `reason`.
    async fn skip(&self, waiting: &Waiting, reason: &str) -> Result<Moved, HandlerError> {
        let (pool, of) = (&self.deps.pool, waiting.of);
        if waiting.is_queued {
            if waiting.starts_over {
                let mut connection = pool.acquire().await.map_err(failed)?;
                forget(&mut connection, of).await.map_err(failed)?;
            }
            let skipped = skip_pending_row(pool, of.meta, of.id, waiting.version, reason).await;
            let is_skipped = skipped.map_err(failed)?;
            return Ok(if is_skipped {
                Moved::Ended
            } else {
                Moved::Changed
            });
        }
        let Some((held, progress)) = take(pool, of).await.map_err(failed)? else {
            return Ok(Moved::Not);
        };
        let sent: u64 = progress.values().map(|place| place.told.sent()).sum();
        let news = News {
            progress,
            ..News::default()
        };
        let said = Said {
            message: &cut_short_message(reason, sent),
            told_pages: None,
        };
        let ended = held.end(pool, of, &news, ("Skipped", sent > 0), said).await;
        Ok(if ended.map_err(failed)? {
            Moved::Ended
        } else {
            Moved::Not
        })
    }

    /// Sends the notification for the time of one turn, and settles it when everybody was told.
    async fn send(
        &self,
        waiting: &Waiting,
        payload: &EventNotificationPayload,
        prepared: &PreparedSend,
    ) -> Result<Moved, HandlerError> {
        let (deps, kind, of) = (self.deps, self.kind, waiting.of);
        let pool = &deps.pool;
        let (held, progress) = if waiting.is_queued {
            let claimed = claim(pool, of, waiting.version, waiting.starts_over).await;
            match claimed.map_err(failed)? {
                Claimed::Held(held, progress) => (held, progress),
                Claimed::Changed => return Ok(Moved::Changed),
                Claimed::Busy => return Ok(Moved::Not),
            }
        } else {
            match take(pool, of).await.map_err(failed)? {
                Some(taken) => taken,
                None => return Ok(Moved::Not),
            }
        };
        let mut news = News {
            progress,
            ..News::default()
        };
        let turn = Turn {
            pool,
            held,
            sender: Sender::new(deps, &self.dispatcher, kind, payload, prepared),
            keeps_every: self.pace.keeps_every,
        };
        let ends_at = Instant::now() + self.pace.turn;
        let may_begin = || Instant::now() < ends_at && self.has_time(self.last_message);
        let ended = if held.tries > MAX_TRIES {
            // Every turn before this one was cut off, as when its messages end the server.
            Ended::Through
        } else {
            turn.tell(prepared, &mut news, &may_begin).await
        };

        let tries = if news.has_come_on { 1 } else { held.tries };
        let (rest, problem) = match ended {
            Ended::Lost => return Ok(Moved::Not),
            Ended::Paused => (Some(Duration::ZERO), None),
            Ended::Unread(error) if tries < MAX_TRIES => {
                let minutes = u64::try_from(tries).unwrap_or(1);
                (Some(Duration::from_secs(60 * minutes)), Some(error))
            }
            Ended::Unread(_) | Ended::Through => (None, None),
        };
        let told_pages = (kind == SubscriberNotificationJobKind::IncidentCreated)
            .then(|| told_pages(payload, &news.progress));
        let has_ended = rest.is_none();
        let record = record_of(
            payload,
            prepared,
            deliveries(prepared, &news.progress, has_ended),
        );
        if let Some(rest) = rest {
            let said = Said {
                message: &record.message_under_way(),
                told_pages,
            };
            let paused = held.pause(pool, of, &news, rest, said).await;
            let is_paused = paused.map_err(failed)?;
            return match problem {
                Some(error) => Err(failed(error)),
                None if is_paused => Ok(Moved::On),
                None => Ok(Moved::Not),
            };
        }

        let is_update =
            kind.is_note_update() || kind == SubscriberNotificationJobKind::AnnouncementUpdated;
        let sent_message = if is_update {
            "Update notifications sent successfully to all subscribers."
        } else {
            "Notifications sent successfully to all subscribers."
        };
        let settlement = record.settlement();
        let status = settlement.status();
        let said = Said {
            message: &record.status_message(sent_message),
            told_pages,
        };
        // One that a blocked project cut short is sent on by Resend, as Retry sends on another.
        let can_go_on = settlement == Settlement::FellShort
            || (settlement == Settlement::Skipped && record.sent() > 0);
        let ended = held.end(pool, of, &news, (status, can_go_on), said).await;
        if !ended.map_err(failed)? {
            return Ok(Moved::Not);
        }
        write_feed_entry(deps, kind, payload, &record).await;
        // Retry of one that fell short sends it to every page that was not told, an added one too.
        if kind == SubscriberNotificationJobKind::IncidentCreated
            && settlement != Settlement::FellShort
        {
            queue_again_for_added_pages(deps, payload, prepared, status).await;
        }
        Ok(Moved::Ended)
    }
}

/// What a notification did so far on each page, in the order of `prepared`, and behind them the
/// pages it was sent on that it does not go to any more. `has_ended`: a page that is not through
/// was given up.
fn deliveries(prepared: &PreparedSend, progress: &Progress, has_ended: bool) -> Vec<PageDelivery> {
    let mut deliveries = Vec::with_capacity(prepared.pages.len());
    for PreparedPage { page, send } in &prepared.pages {
        let place = progress.get(&page.id);
        deliveries.push(match (send, place) {
            (Ok(_), place) => {
                let nothing = || PageDelivery::to(&page.dashboard_name, None);
                let mut told = place.map_or_else(nothing, |place| place.told.clone());
                if has_ended && !place.is_some_and(Place::has_ended) {
                    told.stop(Stopped::Failed);
                }
                told
            }
            // It was told until its settings turned that off. Nobody is missing there since.
            (Err(_), Some(place)) if place.told.sent() > 0 => place.told.clone().without_failures(),
            (Err(reason), _) => PageDelivery::passed_over(&page.dashboard_name, *reason),
        });
    }
    let is_prepared = |id: &Uuid| prepared.pages.iter().any(|known| known.page.id == *id);
    let left = progress
        .iter()
        .filter(|(id, place)| place.told.sent() > 0 && !is_prepared(id));
    deliveries.extend(left.map(|(_, place)| place.told.clone().without_failures()));
    deliveries
}

/// The pages whose subscribers were all told of a new incident, by this notification or one
/// before it.
fn told_pages(payload: &EventNotificationPayload, progress: &Progress) -> Vec<String> {
    let told = progress.iter().filter(|(_, place)| place.is_told());
    let mut pages: Vec<String> = payload.already_notified_pages.iter().cloned().collect();
    pages.extend(told.map(|(id, _)| id.to_string()));
    pages.sort();
    pages
}

/// Reads the notification of `kind` that has waited longest: one that is queued, or one that is
/// under way and that no turn has. One that is due later is not read, and neither is one whose
/// original is under way. Not those of the records `$3`, nor any of the projects `$4`.
fn waiting_query(kind: SubscriberNotificationJobKind) -> String {
    let meta = kind.meta();
    let published = if meta.requires_published {
        r#"AND it."isPublished" = TRUE"#
    } else {
        ""
    };
    let should_notify = meta
        .should_notify_col
        .map(|column| format!(r#"AND COALESCE(it."{column}", FALSE) = TRUE"#))
        .unwrap_or_default();
    let (original, original_has_ended) = match meta.create_status_col_for_update {
        Some(column) => (
            format!(r#"it."{column}""#),
            format!(r#"AND it."{column}" IS DISTINCT FROM 'InProgress'"#),
        ),
        None => ("NULL::text".to_owned(), String::new()),
    };
    let has_no_told_page = if kind == SubscriberNotificationJobKind::IncidentCreated {
        r#"it."statusPagesNotifiedOnCreation" = '[]'::jsonb"#
    } else {
        "NULL::boolean"
    };
    format!(
        r#"SELECT it."_id", it."projectId", it."version", it."{status}" AS "status",
                  it."{message}" AS "message", {original} AS "originalStatus",
                  {has_no_told_page} AS "hasNoToldPage", kept."progress"
           FROM "{table}" it
           LEFT JOIN public."ou_subscriber_sendings" kept
             ON kept."record_table" = $1 AND kept."status_column" = $2
            AND kept."record_id" = it."_id"
           WHERE it."deletedAt" IS NULL
             AND it."{status}" IN ('Pending', 'InProgress')
             AND ((it."{status}" = 'Pending' {should_notify})
                  OR (it."{status}" = 'InProgress' AND kept."id" IS NOT NULL
                      AND kept."ended_at" IS NULL))
             AND (kept."id" IS NULL OR kept."free_at" <= now())
             {original_has_ended}
             {published}
             {due}
             AND NOT (it."_id" = ANY($3::uuid[]))
             AND NOT (it."projectId" = ANY($4::uuid[]))
           ORDER BY COALESCE(kept."free_at", it."createdAt"), it."_id"
           LIMIT 1"#,
        table = meta.table,
        status = meta.status_col,
        message = meta.msg_col,
        due = is_due(kind, "$5").unwrap_or_default(),
    )
}

/// The condition that the time of a row of `kind` has come, which the parameter `now` gives: an
/// announcement waits until it is shown, a maintenance event until its status pages show it. No
/// other row waits for a time.
fn is_due(kind: SubscriberNotificationJobKind, now: &str) -> Option<String> {
    let column = match kind {
        SubscriberNotificationJobKind::AnnouncementCreated => "showAnnouncementAt",
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated => "publishOnStatusPageAt",
        _ => return None,
    };
    Some(format!(
        r#"AND ("{column}" IS NULL OR "{column}" <= {now})"#
    ))
}

async fn skip_disabled_pending_rows(
    pool: &PgPool,
    kind: SubscriberNotificationJobKind,
    now: DateTime<Utc>,
) {
    let meta = kind.meta();
    let Some(should_col) = meta.should_notify_col else {
        return;
    };
    let published_pred = if meta.requires_published {
        r#"AND "isPublished" = TRUE"#
    } else {
        ""
    };
    let is_due = is_due(kind, "$2");
    let skip_sql = format!(
        r#"UPDATE "{table}"
           SET "{status}" = 'Skipped',
               "{msg}" = 'Notifications are disabled for this event.',
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id" FROM "{table}"
               WHERE "deletedAt" IS NULL
                 AND "{status}" = 'Pending'
                 AND COALESCE("{should_col}", FALSE) = FALSE
                 {published_pred}
                 {due_pred}
               ORDER BY "_id" ASC
               LIMIT $1
           )
           RETURNING "_id""#,
        table = meta.table,
        status = meta.status_col,
        msg = meta.msg_col,
        due_pred = is_due.as_deref().unwrap_or_default(),
    );
    let mut skip = sqlx::query_scalar(sqlx::AssertSqlSafe(skip_sql.as_str())).bind(BATCH_LIMIT);
    if is_due.is_some() {
        skip = skip.bind(now);
    }
    let skipped: Result<Vec<Uuid>, sqlx::Error> = skip.fetch_all(pool).await;
    match skipped {
        Ok(ids) => announce_update(meta.table, &ids, &[meta.status_col, meta.msg_col]).await,
        Err(error) => {
            tracing::warn!(table = meta.table, %error, "Notifications that are turned off could not be marked as skipped");
        }
    }
}

/// What the notification `kind` of the row `id` tells its subscribers. `None` when there is
/// nothing to tell them now ([`reason_to_skip`]).
pub(super) async fn load_event_payload(
    pool: &PgPool,
    kind: SubscriberNotificationJobKind,
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    if is_in_first_state(pool, kind, id).await? {
        return Ok(None);
    }
    let addition = match addition_query(kind) {
        None => None,
        Some(sql) => {
            let row: Option<Addition> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(id)
                .fetch_optional(pool)
                .await?;
            if row.is_none() {
                return Ok(None);
            }
            row
        }
    };
    let id = addition.as_ref().map_or(id, |(record_id, ..)| *record_id);
    let payload = match kind.subject() {
        Subject::Incident => load_incident_event_payload(pool, kind, id, project_id).await?,
        Subject::Episode => load_episode_event_payload(pool, id, project_id).await?,
        Subject::Maintenance => {
            load_scheduled_maintenance_event_payload(pool, id, project_id, now).await?
        }
        Subject::Announcement => {
            load_announcement_event_payload(pool, kind, id, project_id, now).await?
        }
    };
    let Some(mut payload) = payload else {
        return Ok(None);
    };
    let Some((_, note, posted_at, state, color)) = addition else {
        return Ok(Some(payload));
    };
    payload.note = note.as_deref().map(MessageValue::of_markdown);
    payload.posted_at = posted_at;
    // A new state is told also when it was deleted since; a note, only with the one it names.
    payload.is_new_state = kind.is_state_change() || state.is_some();
    if payload.is_new_state {
        payload.state_name = state;
        payload.state_color = color;
    }
    Ok(Some(payload))
}

/// What a public note or a new state adds to the record it is on: that record, the note and when
/// it was posted, and the state the record moved to with its color.
type Addition = (
    Uuid,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<String>,
);

/// Reads the [`Addition`] of a notification about a note or a new state. A note says the state
/// it was posted with; its later versions tell of no change.
fn addition_query(kind: SubscriberNotificationJobKind) -> Option<String> {
    use SubscriberNotificationJobKind as Kind;
    let record = match kind.subject() {
        Subject::Incident => "incidentId",
        Subject::Episode => "incidentEpisodeId",
        Subject::Maintenance => "scheduledMaintenanceId",
        Subject::Announcement => return None,
    };
    let state = match kind {
        Kind::IncidentStateChanged | Kind::EpisodeStateChanged => r#"said."incidentStateId""#,
        Kind::ScheduledMaintenanceStateChanged => r#"said."scheduledMaintenanceStateId""#,
        Kind::IncidentNoteCreated => r#"said."postedWithIncidentStateId""#,
        Kind::ScheduledMaintenanceNoteCreated => r#"said."postedWithScheduledMaintenanceStateId""#,
        Kind::EpisodeNoteCreated
        | Kind::IncidentNoteUpdated
        | Kind::EpisodeNoteUpdated
        | Kind::ScheduledMaintenanceNoteUpdated => "NULL",
        _ => return None,
    };
    let states = match kind.subject() {
        Subject::Maintenance => "ScheduledMaintenanceState",
        _ => "IncidentState",
    };
    let note = if kind.is_state_change() {
        "NULL::text, NULL::timestamptz"
    } else {
        r#"said."note", COALESCE(said."postedAt", said."createdAt")"#
    };
    let table = kind.meta().table;
    Some(format!(
        r#"SELECT said."{record}", {note}, state."name", state."color"
           FROM "{table}" said
           LEFT JOIN "{states}" state ON state."_id" = {state} AND state."deletedAt" IS NULL
           WHERE said."_id" = $1 AND said."deletedAt" IS NULL"#
    ))
}

async fn load_incident_event_payload(
    pool: &PgPool,
    kind: SubscriberNotificationJobKind,
    id: Uuid,
    project_id: Uuid,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    // Any other message about the incident does not read the postmortem: it may be a draft.
    let is_postmortem = kind == SubscriberNotificationJobKind::IncidentPostmortemPublished;
    let row = sqlx::query(
        r#"SELECT i."title", i."description", i."incidentNumber",
                  i."isVisibleOnStatusPage", COALESCE(i."isPrivate", FALSE) AS "isPrivate",
                  COALESCE(i."isScopedToStatusPages", FALSE) AS "isScopedToStatusPages",
                  i."statusPagesNotifiedOnCreation",
                  COALESCE(i."showPostmortemOnStatusPage", FALSE) AS "showPostmortemOnStatusPage",
                  CASE WHEN $2 THEN i."postmortemNote" END AS "postmortemNote", i."customFields",
                  s."name" AS "stateName", s."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "Incident" i
           LEFT JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(is_postmortem)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let visible: bool = r.try_get("isVisibleOnStatusPage").unwrap_or(false);
    let is_private: bool = r.try_get("isPrivate").unwrap_or(false);
    if !visible || is_private {
        return Ok(None);
    }
    let postmortem_note: Option<String> = r.try_get("postmortemNote").ok().flatten();
    if is_postmortem {
        let show_pm: bool = r.try_get("showPostmortemOnStatusPage").unwrap_or(false);
        if !show_pm
            || postmortem_note
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
        {
            return Ok(None);
        }
    }
    let monitors: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1"#)
            .bind(id)
            .fetch_all(pool)
            .await?;
    if monitors.is_empty() {
        return Ok(None);
    }
    let is_scoped: bool = r.try_get("isScopedToStatusPages").unwrap_or(false);
    let scoped_pages = if is_scoped {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "statusPageId" FROM "IncidentStatusPage" WHERE "incidentId" = $1"#,
        )
        .bind(id)
        .fetch_all(pool)
        .await?;
        Some(ids)
    } else {
        None
    };
    let incident_labels: Vec<String> = sqlx::query_scalar(
        r#"SELECT l."name"
           FROM "IncidentLabel" il
           JOIN "Label" l ON l."_id" = il."labelId" AND l."deletedAt" IS NULL
           WHERE il."incidentId" = $1
           ORDER BY l."name" ASC"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let raw_custom_fields: Option<Value> = r.try_get("customFields").ok().flatten();
    let incident_custom_fields =
        IncidentCustomFields::load(pool, project_id, raw_custom_fields.as_ref()).await?;
    let title: String = r.try_get("title").unwrap_or_default();
    let description: String = description_for_visitors(
        r.try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
            .as_deref(),
    );
    let state_name: Option<String> = r.try_get("stateName").ok().flatten();
    let state_color: Option<String> = r.try_get("stateColor").ok().flatten();
    let sev_name: Option<String> = r.try_get("sevName").ok().flatten();
    let sev_color: Option<String> = r.try_get("sevColor").ok().flatten();
    let number: Option<i32> = r.try_get("incidentNumber")?;
    let already_notified: HashSet<String> =
        if kind == SubscriberNotificationJobKind::IncidentCreated {
            r.try_get::<Option<Value>, _>("statusPagesNotifiedOnCreation")
                .ok()
                .flatten()
                .and_then(|v| v.as_array().cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_ascii_lowercase()))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            HashSet::new()
        };

    Ok(Some(EventNotificationPayload {
        project_id,
        title,
        description: MessageValue::of_markdown(&description),
        details_path: format!("/incidents/{id}"),
        incident_number: number.map(|number| number.to_string()).unwrap_or_default(),
        severity_name: sev_name,
        severity_color: sev_color,
        state_name,
        state_color,
        postmortem: postmortem_note.as_deref().map(MessageValue::of_markdown),
        incident_labels,
        incident_custom_fields,
        incident_reaches: Some(vec![IncidentReach {
            monitor_ids: monitors,
            scoped_page_ids: scoped_pages,
        }]),
        already_notified_pages: already_notified,
        incident_id: Some(id),
        ..EventNotificationPayload::default()
    }))
}

async fn load_episode_event_payload(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT e."title", e."description",
                  e."isVisibleOnStatusPage", COALESCE(e."isPrivate", FALSE) AS "isPrivate",
                  s."name" AS "stateName", s."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "IncidentEpisode" e
           LEFT JOIN "IncidentState" s ON s."_id" = e."currentIncidentStateId" AND s."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = e."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let visible: bool = r.try_get("isVisibleOnStatusPage").unwrap_or(false);
    let is_private: bool = r.try_get("isPrivate").unwrap_or(false);
    if !visible || is_private {
        return Ok(None);
    }
    let members = load_episode_member_reaches(pool, id).await?;
    if !members.has_monitors {
        return Ok(None);
    }
    let title: String = r.try_get("title").unwrap_or_default();
    let description: String = description_for_visitors(
        r.try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
            .as_deref(),
    );
    let state_name: Option<String> = r.try_get("stateName").ok().flatten();
    let state_color: Option<String> = r.try_get("stateColor").ok().flatten();
    let sev_name: Option<String> = r.try_get("sevName").ok().flatten();
    let sev_color: Option<String> = r.try_get("sevColor").ok().flatten();
    Ok(Some(EventNotificationPayload {
        project_id,
        title,
        description: MessageValue::of_markdown(&description),
        details_path: format!("/incidents/{id}"),
        severity_name: sev_name,
        severity_color: sev_color,
        state_name,
        state_color,
        incident_reaches: Some(members.reaches),
        episode_id: Some(id),
        ..EventNotificationPayload::default()
    }))
}

async fn load_scheduled_maintenance_event_payload(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT m."title", m."description", m."startsAt", m."endsAt",
                  m."isVisibleOnStatusPage", m."publishOnStatusPageAt",
                  s."name" AS "stateName", s."color" AS "stateColor"
           FROM "ScheduledMaintenance" m
           LEFT JOIN "ScheduledMaintenanceState" s
             ON s."_id" = m."currentScheduledMaintenanceStateId" AND s."deletedAt" IS NULL
           WHERE m."_id" = $1 AND m."deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let visible: bool = r.try_get("isVisibleOnStatusPage").unwrap_or(false);
    let publish_at: Option<DateTime<Utc>> = r.try_get("publishOnStatusPageAt").ok().flatten();
    if !visible || publish_at.is_some_and(|dt| dt > now) {
        return Ok(None);
    }
    let pages: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "statusPageId" FROM "ScheduledMaintenanceStatusPage"
           WHERE "scheduledMaintenanceId" = $1"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let monitors: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorId" FROM "ScheduledMaintenanceMonitor"
           WHERE "scheduledMaintenanceId" = $1"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    // A maintenance event is announced only on the status pages picked on it
    // (`getStatusPagesToSendNotification(event.statusPages)`): with none picked, on none,
    // though its monitors stand on pages.
    if pages.is_empty() {
        return Ok(None);
    }
    let title: String = r.try_get("title").unwrap_or_default();
    let description: String = r
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let starts_at: Option<DateTime<Utc>> = r.try_get("startsAt").ok().flatten();
    let ends_at: Option<DateTime<Utc>> = r.try_get("endsAt").ok().flatten();
    let state_name: Option<String> = r.try_get("stateName").ok().flatten();
    let state_color: Option<String> = r.try_get("stateColor").ok().flatten();
    Ok(Some(EventNotificationPayload {
        project_id,
        title,
        description: MessageValue::of_markdown(&description),
        details_path: format!("/scheduled-events/{id}"),
        state_name,
        state_color,
        starts_at,
        ends_at,
        has_publish_time: publish_at.is_some(),
        monitor_ids: monitors,
        explicit_page_ids: Some(pages),
        scheduled_maintenance_id: Some(id),
        ..EventNotificationPayload::default()
    }))
}

async fn load_announcement_event_payload(
    pool: &PgPool,
    kind: SubscriberNotificationJobKind,
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "title", "description", "showAnnouncementAt", "endAnnouncementAt"
           FROM "StatusPageAnnouncement"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let show_at: Option<DateTime<Utc>> = r.try_get("showAnnouncementAt")?;
    if show_at.is_some_and(|dt| dt > now) || is_over(kind, r.try_get("endAnnouncementAt")?, now) {
        return Ok(None);
    }
    let pages: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "statusPageId" FROM "AnnouncementStatusPage"
           WHERE "announcementId" = $1"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    if pages.is_empty() {
        // Announcements are always scoped strictly to the status pages picked on them.
        return Ok(None);
    }
    let monitors: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorId" FROM "AnnouncementMonitor"
           WHERE "announcementId" = $1"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let title: String = r.try_get("title").unwrap_or_default();
    let description: String = r
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    Ok(Some(EventNotificationPayload {
        project_id,
        title,
        description: MessageValue::of_markdown(&description),
        details_path: format!("/announcements/{id}"),
        monitor_ids: monitors,
        explicit_page_ids: Some(pages),
        announcement_id: Some(id),
        ..EventNotificationPayload::default()
    }))
}

/// An episode's incidents, as they decide which status pages it reaches.
#[derive(Debug, Default)]
pub(super) struct EpisodeMemberReaches {
    /// Whether any of its incidents is on a monitor, private ones included:
    /// an episode on none is not sent (Node's "No monitors are attached to
    /// the incidents in this episode").
    pub(super) has_monitors: bool,
    /// One reach for each of its incidents that a status page may show: a
    /// private incident reaches no page, and does not make the episode count
    /// as limited to pages either.
    reaches: Vec<IncidentReach>,
}

/// The incidents of an episode, each with its monitors and the pages it is
/// limited to (Node's `IncidentStatusPageScope.getEpisodeMemberIncidents` and
/// `getIncidentScopes`): the episode reaches the union of the pages they
/// reach, each through its own scope.
pub(super) async fn load_episode_member_reaches(
    pool: &PgPool,
    episode_id: Uuid,
) -> Result<EpisodeMemberReaches, sqlx::Error> {
    let members: Vec<(Uuid, bool, bool)> = sqlx::query_as(
        r#"SELECT DISTINCT i."_id",
                  COALESCE(i."isPrivate", FALSE),
                  i."isScopedToStatusPages"
           FROM "IncidentEpisodeMember" m
           JOIN "Incident" i ON i."_id" = m."incidentId" AND i."deletedAt" IS NULL
           WHERE m."incidentEpisodeId" = $1 AND m."deletedAt" IS NULL"#,
    )
    .bind(episode_id)
    .fetch_all(pool)
    .await?;
    if members.is_empty() {
        return Ok(EpisodeMemberReaches::default());
    }
    let incident_ids: Vec<Uuid> = members.iter().map(|(id, _, _)| *id).collect();
    let monitor_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "incidentId", "monitorId" FROM "IncidentMonitor"
           WHERE "incidentId" = ANY($1::uuid[])"#,
    )
    .bind(&incident_ids)
    .fetch_all(pool)
    .await?;
    let scope_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "incidentId", "statusPageId" FROM "IncidentStatusPage"
           WHERE "incidentId" = ANY($1::uuid[])"#,
    )
    .bind(&incident_ids)
    .fetch_all(pool)
    .await?;

    let mut monitors_by_incident: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (incident_id, monitor_id) in monitor_rows {
        monitors_by_incident
            .entry(incident_id)
            .or_default()
            .push(monitor_id);
    }
    let mut pages_by_incident: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (incident_id, page_id) in scope_rows {
        pages_by_incident
            .entry(incident_id)
            .or_default()
            .push(page_id);
    }

    let has_monitors = !monitors_by_incident.is_empty();
    let reaches = members
        .into_iter()
        .filter(|(_, is_private, _)| !is_private)
        .map(|(incident_id, _, is_scoped)| IncidentReach {
            monitor_ids: monitors_by_incident
                .remove(&incident_id)
                .unwrap_or_default(),
            // The flag decides, not the list: a scoped incident whose pages
            // were all deleted reaches nothing.
            scoped_page_ids: is_scoped
                .then(|| pages_by_incident.remove(&incident_id).unwrap_or_default()),
        })
        .collect();
    Ok(EpisodeMemberReaches {
        has_monitors,
        reaches,
    })
}
