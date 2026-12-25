//! One run of a subscriber notification job: which rows wait, what each of them tells its
//! subscribers, and what became of it.

use super::added_pages::{queue_again_for_added_pages, record_told_pages};
use super::delivery::{deliver_event_to_subscribers, ChatClients};
use super::delivery_record::Settlement;
use super::feed_text::write_feed_entry;
use super::pages::prepare_send;
use super::skip_reasons::{is_in_first_state, reason_to_skip, skip_pending_row};
use super::*;
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::incident_custom_fields::IncidentCustomFields;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::ChannelDispatcher;
use chrono::{DateTime, Utc};
use futures::stream::{self, Stream, StreamExt, TryStreamExt};
use ou_cache::redis_semaphore::Semaphore;
use ou_db_pg::announce_update;
use ou_db_pg::heap_future::boxed;
use ou_markdown::remove_openstack_reach_from_description;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{Mutex as TokioMutex, Semaphore as Places};
use uuid::Uuid;

/// Runs one of the 15 event/update/note/timeline/postmortem/announcement/maintenance
/// status page subscriber notification jobs (`#14049`), delivering notifications across
/// projects concurrently while capping each project to
/// `SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT` (`#14693`).
pub async fn run_subscriber_notification_job(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    kind: SubscriberNotificationJobKind,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let meta = kind.meta();
    let now = Utc::now();

    // Rows with shouldNotify = FALSE are skipped directly.
    skip_disabled_pending_rows(&deps.pool, kind, now).await;

    let processed = Arc::new(AtomicU64::new(0));
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let max_per_project = max_concurrent_sends_per_project_from_env(&deps.env);
    let batch_concurrency = max_per_project.saturating_add(2).max(4);
    let semaphore = Semaphore::from_backend(deps.valkey.as_deref());
    let job_name = kind.job_name();
    let first_error: Arc<TokioMutex<Option<HandlerError>>> = Arc::new(TokioMutex::new(None));

    let run_ctx = PendingSubscriberEventRunContext {
        deps,
        dispatcher: &dispatcher,
        semaphore: &semaphore,
        deadline,
        kind,
        meta,
        job_name,
        max_per_project,
        now,
        processed: &processed,
    };

    // Every row waits for its turn: so many of one project are sent at once, and so many in all.
    // One that waits holds up no other project's.
    let turns = Turns {
        of_projects: Mutex::default(),
        of_one_project: max_per_project,
        of_all: Places::new(batch_concurrency),
    };
    pending_rows(&run_ctx)
        .for_each_concurrent(None, |row| {
            let (run_ctx, turns) = (&run_ctx, &turns);
            let first_error = Arc::clone(&first_error);
            async move {
                if let Err(err) = turns.tell(run_ctx, row).await {
                    let mut slot = first_error.lock().await;
                    if slot.is_none() {
                        *slot = Some(err);
                    }
                }
            }
        })
        .await;

    if let Some(err) = first_error.lock().await.take() {
        return Err(err);
    }

    Ok(processed.load(Ordering::Relaxed))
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

/// The row a page of rows ended with: when it was made, and its id.
type LastRead = (DateTime<Utc>, Uuid);

/// The next rows that wait to be told and are due, the oldest first, those after `after`. One
/// that is due later is not among them, and takes the place of none that is due now.
async fn select_pending_subscriber_event_rows(
    pool: &PgPool,
    kind: SubscriberNotificationJobKind,
    now: DateTime<Utc>,
    after: Option<LastRead>,
) -> Result<Vec<PgRow>, HandlerError> {
    let meta = kind.meta();
    let published_pred = if meta.requires_published {
        r#"AND "isPublished" = TRUE"#
    } else {
        ""
    };
    let should_pred = match meta.should_notify_col {
        Some(col) => format!(r#"AND COALESCE("{col}", FALSE) = TRUE"#),
        None => String::new(),
    };
    let create_col_select = match meta.create_status_col_for_update {
        Some(col) => format!(r#", "{col}" AS "createStatus""#),
        None => r#", NULL::text AS "createStatus""#.to_string(),
    };
    let is_due = is_due(kind, "$4");
    let select_sql = format!(
        r#"SELECT "_id", "projectId", "version", "createdAt"{create_col_select}
           FROM "{table}"
           WHERE "deletedAt" IS NULL
             AND "{status}" = 'Pending'
             {should_pred}
             {published_pred}
             {due_pred}
             AND ($2::timestamptz IS NULL OR ("createdAt", "_id") > ($2, $3))
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $1"#,
        table = meta.table,
        status = meta.status_col,
        due_pred = is_due.as_deref().unwrap_or_default(),
    );

    let mut select = sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
        .bind(BATCH_LIMIT)
        .bind(after.map(|(created_at, _)| created_at))
        .bind(after.map(|(_, id)| id));
    if is_due.is_some() {
        select = select.bind(now);
    }
    select.fetch_all(pool).await.map_err(failed)
}

/// Everything that waits to be told and is due, the oldest first, read a page at a time.
fn pending_rows<'a>(
    ctx: &'a PendingSubscriberEventRunContext<'a>,
) -> impl Stream<Item = Result<PgRow, HandlerError>> + 'a {
    // What the next page comes after: nothing for the first one, and none after the last one.
    let first: Option<Option<LastRead>> = Some(None);
    stream::try_unfold(first, move |next| async move {
        let Some(after) = next else {
            return Ok(None);
        };
        let rows =
            select_pending_subscriber_event_rows(&ctx.deps.pool, ctx.kind, ctx.now, after).await?;
        let last = match rows.last() {
            Some(row) => Some((
                row.try_get("createdAt").map_err(failed)?,
                row.try_get("_id").map_err(failed)?,
            )),
            None => None,
        };
        let is_full = i64::try_from(rows.len()).is_ok_and(|rows| rows >= BATCH_LIMIT);
        let next = is_full.then_some(last);
        Ok(Some((stream::iter(rows).map(Ok), next)))
    })
    .try_flatten()
}

/// How many rows of a run are sent at once.
struct Turns {
    of_projects: Mutex<HashMap<Uuid, Arc<Places>>>,
    of_one_project: usize,
    of_all: Places,
}

impl Turns {
    /// Tells of `row` when its turn comes, unless the run's time is up by then.
    async fn tell(
        &self,
        ctx: &PendingSubscriberEventRunContext<'_>,
        row: Result<PgRow, HandlerError>,
    ) -> Result<(), HandlerError> {
        let row = row?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let of_project = {
            let mut of_projects = self.of_projects.lock();
            let places = of_projects
                .entry(project_id)
                .or_insert_with(|| Arc::new(Places::new(self.of_one_project)));
            Arc::clone(places)
        };
        let _of_project = of_project.acquire().await.map_err(failed)?;
        let _of_all = self.of_all.acquire().await.map_err(failed)?;
        if ctx.deadline.has_passed() {
            return Ok(());
        }
        boxed(|| process_pending_subscriber_event_row(ctx, row)).await
    }
}

struct PendingSubscriberEventRunContext<'a> {
    deps: &'a ExecutorDeps,
    dispatcher: &'a ChannelDispatcher,
    semaphore: &'a Semaphore,
    deadline: &'a JobDeadline,
    kind: SubscriberNotificationJobKind,
    meta: JobMetadata,
    job_name: &'a str,
    max_per_project: usize,
    now: DateTime<Utc>,
    processed: &'a AtomicU64,
}

async fn process_pending_subscriber_event_row(
    ctx: &PendingSubscriberEventRunContext<'_>,
    row: PgRow,
) -> Result<(), HandlerError> {
    let PendingSubscriberEventRunContext {
        deps,
        semaphore,
        kind,
        meta,
        job_name,
        max_per_project,
        now,
        processed,
        ..
    } = *ctx;
    let id: Uuid = row.try_get("_id").map_err(failed)?;
    let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
    let version: i32 = row.try_get("version").unwrap_or(1);
    let create_status: Option<String> = row.try_get("createStatus").ok().flatten();

    // Update-vs-Create coordination (Jobs #4, #8, #13, #16).
    if let Some(ref c_st) = create_status {
        if c_st == "InProgress" {
            // Leave Pending while original post is still sending.
            return Ok(());
        }
        if c_st == "Pending" {
            let reason = "Subscribers have not been notified about the original post yet.";
            if skip_pending_row(&deps.pool, meta, id, version, reason)
                .await
                .map_err(failed)?
            {
                processed.fetch_add(1, Ordering::Relaxed);
            }
            return Ok(());
        }
    }

    // All that the message needs is read before the row is claimed: what cannot be read now is
    // read again by the next run, and nobody was sent anything.
    let payload = load_event_payload(&deps.pool, kind, id, project_id, now).await;
    let Some(payload) = payload.map_err(failed)? else {
        // Hidden, private, unpublished postmortem, future announcement, or zero monitors.
        let reason = reason_to_skip(&deps.pool, kind, id, now)
            .await
            .map_err(failed)?;
        let Some(reason) = reason else {
            return Ok(());
        };
        if skip_pending_row(&deps.pool, meta, id, version, reason)
            .await
            .map_err(failed)?
        {
            processed.fetch_add(1, Ordering::Relaxed);
        }
        return Ok(());
    };

    // Per-project fairness slot (`SubscriberNotificationRunLimit.takeProjectSlot`, #14693):
    // at most SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT notifications
    // of one project are sent at once; excess notifications stay Pending while other
    // projects proceed immediately.
    let permit = match take_project_slot(semaphore, job_name, project_id, max_per_project).await {
        ProjectSlotOutcome::Acquired(permit) => permit,
        ProjectSlotOutcome::Busy => return Ok(()),
    };
    let sent = send_event(ctx, &payload, id, version).await;
    release_project_slot(semaphore, permit, job_name, project_id).await;
    if sent? {
        processed.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

/// Sends the notification of the row `id`, settles the row and writes the feed. Whether this run
/// was the one to send it.
async fn send_event(
    ctx: &PendingSubscriberEventRunContext<'_>,
    payload: &EventNotificationPayload,
    id: Uuid,
    version: i32,
) -> Result<bool, HandlerError> {
    let (deps, kind, meta) = (ctx.deps, ctx.kind, ctx.meta);
    let prepared = prepare_send(deps, kind, payload).await.map_err(failed)?;
    // Atomic hook-free CAS claim: Pending -> InProgress (preserving version).
    if !claim_pending_row(&deps.pool, meta, id, version, ctx.now)
        .await
        .map_err(failed)?
    {
        return Ok(false);
    }
    let record = deliver_event_to_subscribers(
        deps,
        ctx.dispatcher,
        kind,
        payload,
        &prepared,
        ChatClients::default(),
        ctx.deadline,
    )
    .await;
    let is_update =
        kind.is_note_update() || kind == SubscriberNotificationJobKind::AnnouncementUpdated;
    let sent_message = if is_update {
        "Update notifications sent successfully to all subscribers."
    } else {
        "Notifications sent successfully to all subscribers."
    };
    // Only a new incident remembers the pages that were told.
    let retries_only_missed = kind == SubscriberNotificationJobKind::IncidentCreated;
    let message = record.status_message(sent_message, retries_only_missed);
    let status = record.settlement().status();
    if kind == SubscriberNotificationJobKind::IncidentCreated {
        record_told_pages(&deps.pool, id, &record.told_pages).await;
    }
    let settled = settle_notification_status(&deps.pool, meta, id, status, &message).await;
    write_feed_entry(deps, kind, payload, &record).await;
    settled.map_err(failed)?;
    // Retry of one that fell short sends it to every page that was not told, an added one too.
    if kind == SubscriberNotificationJobKind::IncidentCreated
        && record.settlement() != Settlement::FellShort
    {
        queue_again_for_added_pages(deps, payload, &prepared, status).await;
    }
    Ok(true)
}

async fn claim_pending_row(
    pool: &PgPool,
    meta: JobMetadata,
    id: Uuid,
    version: i32,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let claimed_set = match meta.claimed_at_col {
        Some(col) => format!(r#", "{col}" = $3"#),
        None => String::new(),
    };
    let sql = format!(
        r#"UPDATE "{table}"
           SET "{status}" = 'InProgress'{claimed_set},
               "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "version" = $2
             AND "{status}" = 'Pending'
             AND "deletedAt" IS NULL"#,
        table = meta.table,
        status = meta.status_col,
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(version);
    if meta.claimed_at_col.is_some() {
        query = query.bind(now);
    }
    let res = query.execute(pool).await?;
    if res.rows_affected() == 1 {
        if let Some((upd_status_col, upd_msg_col)) = meta.also_skip_update_col {
            let skip_upd = format!(
                r#"UPDATE "{table}"
                   SET "{upd_status_col}" = 'Skipped',
                       "{upd_msg_col}" = 'Covered by original note notification.',
                       "updatedAt" = NOW()
                   WHERE "_id" = $1
                     AND "{upd_status_col}" = 'Pending'
                     AND "deletedAt" IS NULL"#,
                table = meta.table,
            );
            let _ = sqlx::query(sqlx::AssertSqlSafe(skip_upd.as_str()))
                .bind(id)
                .execute(pool)
                .await;
        }
        Ok(true)
    } else {
        Ok(false)
    }
}

async fn settle_notification_status(
    pool: &PgPool,
    meta: JobMetadata,
    id: Uuid,
    status: &str,
    message: &str,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"UPDATE "{table}" it
           SET "{status}" = $2, "{message}" = $3, "updatedAt" = NOW()
           FROM "{table}" was
           WHERE it."_id" = $1 AND was."_id" = it."_id" AND it."deletedAt" IS NULL
           RETURNING was."{status}" IS DISTINCT FROM it."{status}",
                     was."{message}" IS DISTINCT FROM it."{message}""#,
        table = meta.table,
        status = meta.status_col,
        message = meta.msg_col,
    );
    let is_new: Option<(bool, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(status)
        .bind(message)
        .fetch_optional(pool)
        .await?;
    let (status, message) = is_new.unwrap_or_default();
    let changed: Vec<&str> = [(meta.status_col, status), (meta.msg_col, message)]
        .into_iter()
        .filter_map(|(column, is_new)| is_new.then_some(column))
        .collect();
    announce_update(meta.table, &[id], &changed).await;
    Ok(())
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
        Subject::Announcement => load_announcement_event_payload(pool, id, project_id, now).await?,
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
    // What a cloud's failure reaches is for the team alone: see `OPENSTACK_REACH_HEADING`.
    let description: String = remove_openstack_reach_from_description(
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
    let description: String = remove_openstack_reach_from_description(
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
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "title", "description", "showAnnouncementAt"
           FROM "StatusPageAnnouncement"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let show_at: Option<DateTime<Utc>> = r.try_get("showAnnouncementAt").ok().flatten();
    if show_at.is_some_and(|dt| dt > now) {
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
