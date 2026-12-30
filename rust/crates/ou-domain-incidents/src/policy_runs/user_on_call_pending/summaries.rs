//! Sends what stands for the messages that were held for a person
//! (`live_notifications::held`), once it is due. A server takes a summary for a few minutes, and
//! says so anew while it works on it: one that stops leaves it due again. A summary ends only
//! when none of its pages waits for it any more, so nothing that was held is forgotten.
//!
//! It tells of all that was held, but where somebody saw to every one of these pages meanwhile:
//! then nobody is woken for them. One whose record resolved by itself still has to be told of, as
//! its person would have heard of it at once.

use super::execution::is_project_member;
use super::send_again::{is_answered, read_pages};
use super::*;
use crate::live_notifications::{channel_of, DueSummary, HeldPage, Standing};
use crate::on_their_way;
use crate::rules::load_state_definitions;
use crate::state::{is_acknowledged_among, is_resolved_among};
use ou_notifications::held_messages::{LimitedChannel, HELD};
use std::convert::Infallible;
use tokio::sync::Notify;

/// The most summaries that are begun at once.
const DUE_AT_ONCE: i64 = 500;

/// How often the job looks for more that came due while it runs: a storm keeps it for minutes.
const LOOKS_AGAIN_AFTER: Duration = Duration::from_secs(15);

/// How long a server that took a summary has it to itself, and how often it says so anew.
const TAKEN_FOR: Duration = Duration::from_secs(120);
const SAID_ANEW_EVERY: Duration = Duration::from_secs(30);

/// How long one that ended is kept: until its provider has said whether it arrived.
const KEPT_FOR_DAYS: i32 = 2;

/// Begins every summary that is due, and those that come due until `the_rest` of the job is done.
///
/// # Errors
///
/// The database's, when it did not say once which are due.
pub(super) async fn send_what_was_held(
    deps: &UserOnCallPendingDeps<'_>,
    the_rest: &Notify,
) -> Result<UserOnCallPendingReport, sqlx::Error> {
    let mut report = UserOnCallPendingReport::default();
    let mut failed = None;
    loop {
        match begin_what_is_due(deps).await {
            Ok(begun) => report.add(&begun),
            Err(error) => failed = Some(error),
        }
        tokio::select! {
            () = the_rest.notified() => return failed.map_or(Ok(report), Err),
            () = tokio::time::sleep(LOOKS_AGAIN_AFTER) => {}
        }
    }
}

/// Begins every summary that is due, those due longest first, behind the job.
async fn begin_what_is_due(
    deps: &UserOnCallPendingDeps<'_>,
) -> Result<UserOnCallPendingReport, sqlx::Error> {
    let mut report = UserOnCallPendingReport::default();
    let due: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "id", "channel" FROM public."ou_page_summaries"
           WHERE "ended_at" IS NULL AND "due_at" <= statement_timestamp()
           ORDER BY "due_at" LIMIT $1"#,
    )
    .bind(DUE_AT_ONCE)
    .fetch_all(deps.pool)
    .await?;
    if due.is_empty() {
        return Ok(report);
    }
    for (id, channel) in due {
        let Some(channel) = LimitedChannel::of_name(&channel) else {
            continue;
        };
        let (dispatcher, pool) = (deps.dispatcher.clone(), deps.pool.clone());
        // Boxed, so that one that stands in line takes little room.
        let sending = Box::pin(async move { send_summary(&dispatcher, &pool, id).await });
        on_their_way::send(channel_of(channel), sending);
        report.summaries_begun += 1;
    }
    sqlx::query(
        r#"DELETE FROM public."ou_page_summaries"
           WHERE "ended_at" < statement_timestamp() - make_interval(days => $1)"#,
    )
    .bind(KEPT_FOR_DAYS)
    .execute(deps.pool)
    .await?;
    Ok(report)
}

/// Sends the summary `id`, unless it ended or another server has it.
async fn send_summary(dispatcher: &LiveNotificationDispatcher, pool: &PgPool, id: Uuid) {
    let worked = async {
        let Some(summary) = take(pool, id).await? else {
            return Ok(());
        };
        tokio::select! {
            worked = look_after(dispatcher, pool, &summary) => worked,
            never = keep(pool, id) => match never {},
        }
    }
    .await;
    if let Err(error) = worked {
        tracing::error!(summary_id = %id, %error, "Could not send the summary of on-call pages that were held; it is tried again");
    }
}

/// Takes a summary that is due for this server alone: what is held while it is on its way waits
/// for the next one. A page that joins it at this moment is waited for. `None` when it ended, or
/// another server has it.
async fn take(pool: &PgPool, id: Uuid) -> Result<Option<DueSummary>, sqlx::Error> {
    let taken: Option<(Uuid, Uuid, String)> = sqlx::query_as(
        r#"UPDATE public."ou_page_summaries"
           SET "begun_at" = COALESCE("begun_at", clock_timestamp()),
               "due_at" = clock_timestamp() + make_interval(secs => $2)
           WHERE "id" = $1 AND "ended_at" IS NULL AND "due_at" <= clock_timestamp()
           RETURNING "project_id", "user_id", "channel""#,
    )
    .bind(id)
    .bind(TAKEN_FOR.as_secs_f64())
    .fetch_optional(pool)
    .await?;
    Ok(taken.and_then(|(project_id, user_id, channel)| {
        Some(DueSummary {
            id,
            project_id,
            user_id,
            channel: LimitedChannel::of_name(&channel)?,
        })
    }))
}

/// Says again and again that this server still works on the summary `id`.
async fn keep(pool: &PgPool, id: Uuid) -> Infallible {
    loop {
        tokio::time::sleep(SAID_ANEW_EVERY).await;
        let said = sqlx::query(
            r#"UPDATE public."ou_page_summaries"
               SET "due_at" = clock_timestamp() + make_interval(secs => $2)
               WHERE "id" = $1 AND "ended_at" IS NULL"#,
        )
        .bind(id)
        .bind(TAKEN_FOR.as_secs_f64())
        .execute(pool)
        .await;
        if let Err(error) = said {
            tracing::warn!(summary_id = %id, %error, "Could not note that the summary of held on-call pages is still on its way");
        }
    }
}

/// A record that pages were held for.
#[derive(Debug, Clone, Copy)]
struct RecordNow {
    is_acknowledged: bool,
    is_resolved: bool,
    /// Whether somebody acknowledged it, or a person resolved it. Not where it resolved by itself.
    is_seen_to: bool,
}

/// How the page `ctx` stands, by what became of its `record`.
fn standing_of(ctx: &PendingLogCtx, record: RecordNow) -> Standing {
    let waits_for_answer = ctx.ends_only_by_answer();
    if is_answered(ctx) || waits_for_answer && ctx.run_acknowledged_at.is_some() {
        Standing::SeenTo
    } else if record.is_resolved && !record.is_seen_to {
        Standing::OverByItself
    } else if record.is_resolved || record.is_acknowledged && !waits_for_answer {
        Standing::SeenTo
    } else {
        Standing::Open
    }
}

/// How each of `pages` stands, which are all of one person in one project. Not one whose record
/// was deleted, and none once its person left the project.
async fn read_standings(
    pool: &PgPool,
    pages: &HashMap<Uuid, PendingLogCtx>,
) -> Result<HashMap<Uuid, Standing>, DomainError> {
    let failed = |error: sqlx::Error| DomainError::ServiceUnavailable(error.to_string());
    let mut standings = HashMap::with_capacity(pages.len());
    let Some(any) = pages.values().next() else {
        return Ok(standings);
    };
    if !is_project_member(pool, any).await.map_err(failed)? {
        return Ok(standings);
    }
    for kind in PendingRecordKind::ALL {
        let of_kind: Vec<(Uuid, Uuid, &PendingLogCtx)> = pages
            .iter()
            .filter_map(|(page, ctx)| Some((*page, ctx.record_ref()?, ctx)))
            .filter(|(_, (of, _), _)| *of == kind)
            .map(|(page, (_, record), ctx)| (page, record, ctx))
            .collect();
        if of_kind.is_empty() {
            continue;
        }
        let states = load_state_definitions(pool, kind.state_table(), any.project_id).await?;
        let state = match kind.is_about_incidents() {
            true => "currentIncidentStateId",
            false => "currentAlertStateId",
        };
        let ids: HashSet<Uuid> = of_kind.iter().map(|(_, record, _)| *record).collect();
        let records: Vec<(Uuid, Option<Uuid>, bool)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id", "{state}", "acknowledgedAt" IS NOT NULL FROM "{}"
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
                kind.table()
            )))
            .bind(ids.into_iter().collect::<Vec<_>>())
            .fetch_all(pool)
            .await
            .map_err(failed)?;
        let records: HashMap<Uuid, RecordNow> = records
            .into_iter()
            .map(|(record, state, is_seen_to)| {
                let state = state.map(|state| state.to_string()).unwrap_or_default();
                let now = RecordNow {
                    is_acknowledged: is_acknowledged_among(&states, &state),
                    is_resolved: is_resolved_among(&states, &state),
                    is_seen_to,
                };
                (record, now)
            })
            .collect();
        for (page, record, ctx) in of_kind {
            if let Some(record) = records.get(&record) {
                standings.insert(page, standing_of(ctx, *record));
            }
        }
    }
    Ok(standings)
}

/// A notification that is held: its id, its page, its rule, the number it goes to, its line, and
/// since when.
type HeldRow = (
    Uuid,
    Uuid,
    Option<Uuid>,
    Option<Uuid>,
    String,
    DateTime<Utc>,
);

/// Sends `summary`, and ends those of its pages that nobody has to hear of.
async fn look_after(
    dispatcher: &LiveNotificationDispatcher,
    pool: &PgPool,
    summary: &DueSummary,
) -> Result<(), sqlx::Error> {
    let held: Vec<HeldRow> = sqlx::query_as(
        r#"SELECT n."_id", n."userNotificationLogId", n."userNotificationRuleId",
                  COALESCE(n."userSmsId", n."userCallId"), n."statusMessage", n."createdAt"
           FROM public."ou_held_notifications" AS held
           JOIN "UserOnCallLogTimeline" AS n ON n."_id" = held."notification_id"
           WHERE held."summary_id" = $1 AND n."status" = $2 AND n."deletedAt" IS NULL
           ORDER BY n."createdAt", n."_id""#,
    )
    .bind(summary.id)
    .bind(HELD)
    .fetch_all(pool)
    .await?;
    let ids: HashSet<Uuid> = held.iter().map(|(_, page, ..)| *page).collect();
    let rows = read_pages(pool, &ids.into_iter().collect::<Vec<_>>()).await?;
    let pages_now: HashMap<Uuid, PendingLogCtx> = rows
        .iter()
        .filter_map(|(id, row)| Some((*id, PendingLogCtx::from_row(row, *id, Utc::now())?)))
        .collect();
    let standings = read_standings(pool, &pages_now).await.unwrap_or_else(|error| {
        tracing::warn!(summary_id = %summary.id, %error, "Could not read what became of the pages that were held for a person; their summary tells of all of them");
        pages_now.keys().map(|page| (*page, Standing::Open)).collect()
    });
    let (mut pages, mut over) = (Vec::new(), Vec::new());
    for (id, page_id, rule_id, method_id, line, held_at) in &held {
        let page = pages_now.get(page_id).zip(standings.get(page_id));
        match page.and_then(|(ctx, standing)| Some((ctx, ctx.record_ref()?, *standing))) {
            Some((ctx, record, standing)) => pages.push(HeldPage {
                id: *id,
                rule_id: *rule_id,
                method_id: *method_id,
                line: line.clone(),
                held_at: *held_at,
                page: ctx.to_loaded_page_row(),
                record,
                standing,
            }),
            None => over.push((*id, line.as_str())),
        }
    }
    let sent = dispatcher.send_held(summary, pages).await;
    dispatcher.end_held(summary, &over).await?;
    settle(pool, summary.id, sent?).await
}

/// Notes that a try at the summary `id` came to its end, and ends it once nothing waits for it.
/// Otherwise it is due again after `next_try`.
async fn settle(
    pool: &PgPool,
    id: Uuid,
    next_try: Option<ChronoDuration>,
) -> Result<(), sqlx::Error> {
    let again_in = next_try
        .and_then(|wait| wait.to_std().ok())
        .unwrap_or(TAKEN_FOR);
    sqlx::query(
        r#"UPDATE public."ou_page_summaries"
           SET "begun_at" = NULL,
               "ended_at" = CASE WHEN waits."any" THEN NULL ELSE clock_timestamp() END,
               "due_at" = CASE WHEN waits."any"
                               THEN clock_timestamp() + make_interval(secs => $3)
                               ELSE "due_at" END
           FROM (
               SELECT EXISTS (
                   SELECT 1 FROM public."ou_held_notifications" AS held
                   JOIN "UserOnCallLogTimeline" AS n ON n."_id" = held."notification_id"
                   WHERE held."summary_id" = $1 AND n."status" = $2 AND n."deletedAt" IS NULL
               ) AS "any"
           ) AS waits
           WHERE "id" = $1"#,
    )
    .bind(id)
    .bind(HELD)
    .bind(again_in.as_secs_f64())
    .execute(pool)
    .await?;
    Ok(())
}
