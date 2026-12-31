//! What a change of a record means for its pages that are held ([`super::held`]). One that is
//! raised to a severity that always gets through has its pages go out now. One whose
//! acknowledgement was a mistake has those go out that nobody had needed any more.
//!
//! They leave the summary they were held for, and get one of their own that is due at once and
//! takes no other page. All it has to tell of is this one record, so the page itself goes out
//! ([`super::summary`]).

use super::held::always_gets_through;
use crate::policy_runs::execute_pending::PendingRecordKind;
use chrono::Utc;
use ou_notifications::held_messages::{write_held_again, LimitedChannel, HELD, NOT_NEEDED};
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, PgConnection, PgPool};
use uuid::Uuid;

/// A record: its project, its kind and its id.
pub(crate) type HeldRecord = (Uuid, PendingRecordKind, Uuid);

/// Has the pages about `record` that are held go out now, where its severity is one that always
/// gets through.
///
/// # Errors
///
/// The database's: then they wait for their summary.
pub(crate) async fn let_held_pages_through(
    pool: &PgPool,
    record: HeldRecord,
) -> Result<(), sqlx::Error> {
    let (project, kind, id) = record;
    let is_any_held: bool = sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT EXISTS (SELECT 1 FROM "UserOnCallLogTimeline"
                          WHERE "{}" = $1 AND "status" = $2 AND "deletedAt" IS NULL)"#,
        kind.run_column()
    )))
    .bind(id)
    .bind(HELD)
    .fetch_one(pool)
    .await?;
    if !is_any_held || !does_get_through(pool, record).await? {
        return Ok(());
    }
    let mut write = pool.begin().await?;
    // What a server is telling of at this moment is out before it could go out by itself. A page
    // that is being held takes its person's summaries in the same order: SMS before calls.
    let held: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT n."_id"
           FROM "UserOnCallLogTimeline" AS n
           JOIN public."ou_held_notifications" AS held ON held."notification_id" = n."_id"
           JOIN public."ou_page_summaries" AS summary ON summary."id" = held."summary_id"
           WHERE n."{}" = $1 AND n."projectId" = $2 AND n."status" = $3 AND n."deletedAt" IS NULL
             AND summary."begun_at" IS NULL
           ORDER BY summary."user_id", summary."channel" DESC, summary."id"
           FOR UPDATE OF summary"#,
        kind.run_column()
    )))
    .bind(id)
    .bind(project)
    .bind(HELD)
    .fetch_all(&mut *write)
    .await?;
    into_summaries_of_their_own(&mut write, &held).await?;
    write.commit().await
}

/// Has the pages about `record` wait for a summary again that ended because nobody needed them any
/// more: its acknowledgement or its resolve was taken back. It is due at once, and ends them again
/// where they are still not needed.
///
/// # Errors
///
/// The database's.
pub(crate) async fn hold_pages_again(
    write: &mut PgConnection,
    (project, kind, id): HeldRecord,
) -> Result<(), sqlx::Error> {
    let not_needed: Vec<(Uuid, String, String)> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT n."_id", summary."channel", n."statusMessage"
           FROM "UserOnCallLogTimeline" AS n
           JOIN public."ou_held_notifications" AS held ON held."notification_id" = n."_id"
           JOIN public."ou_page_summaries" AS summary ON summary."id" = held."summary_id"
           WHERE n."{}" = $1 AND n."projectId" = $2 AND n."deletedAt" IS NULL
             AND right(n."statusMessage", length($3)) = $3
           ORDER BY n."_id"
           FOR UPDATE OF n"#,
        kind.run_column()
    )))
    .bind(id)
    .bind(project)
    .bind(NOT_NEEDED)
    .fetch_all(&mut *write)
    .await?;
    let ids: Vec<Uuid> = not_needed.iter().map(|(id, ..)| *id).collect();
    into_summaries_of_their_own(write, &ids).await?;
    for channel in LimitedChannel::ALL {
        let of_channel: Vec<(Uuid, &str)> = not_needed
            .iter()
            .filter(|(_, of, _)| of == channel.name())
            .map(|(id, _, line)| (*id, line.as_str()))
            .collect();
        if !of_channel.is_empty() {
            write_held_again(write, channel, &of_channel, Utc::now()).await?;
        }
    }
    Ok(())
}

/// Whether the severity of a record is one that always gets through.
async fn does_get_through(
    pool: &PgPool,
    (project, kind, id): HeldRecord,
) -> Result<bool, sqlx::Error> {
    let is_of_incidents = kind.is_about_incidents();
    let severity = match is_of_incidents {
        true => "incidentSeverityId",
        false => "alertSeverityId",
    };
    let found: Option<(Uuid, Option<Json<Vec<Uuid>>>)> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT record."{severity}", project."onCallLimitExemptSeverityIds"
               FROM "{}" AS record
               JOIN "Project" AS project ON project."_id" = record."projectId"
               WHERE record."_id" = $1 AND record."{severity}" IS NOT NULL
                 AND record."deletedAt" IS NULL"#,
        kind.table()
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some((severity, chose)) = found else {
        return Ok(false);
    };
    let chose = chose.map(|chosen| chosen.0);
    always_gets_through(pool, (project, is_of_incidents, severity), chose).await
}

/// Takes the notifications `held` out of the summaries that they are in, and into one of its own
/// for each person and channel, which is due now.
async fn into_summaries_of_their_own(
    write: &mut PgConnection,
    held: &[Uuid],
) -> Result<(), sqlx::Error> {
    if held.is_empty() {
        return Ok(());
    }
    sqlx::query(
        r#"WITH was AS (
               SELECT held."notification_id", summary."project_id", summary."user_id",
                      summary."channel"
               FROM public."ou_held_notifications" AS held
               JOIN public."ou_page_summaries" AS summary ON summary."id" = held."summary_id"
               WHERE held."notification_id" = ANY($1)
           ), own AS (
               INSERT INTO public."ou_page_summaries"
                   ("id", "project_id", "user_id", "channel", "takes_more", "due_at")
               SELECT gen_random_uuid(), "project_id", "user_id", "channel", FALSE,
                      clock_timestamp()
               FROM was GROUP BY "project_id", "user_id", "channel"
               RETURNING "id", "project_id", "user_id", "channel"
           )
           UPDATE public."ou_held_notifications" AS held
           SET "summary_id" = own."id", "sent_with" = NULL
           FROM was JOIN own USING ("project_id", "user_id", "channel")
           WHERE held."notification_id" = was."notification_id""#,
    )
    .bind(held)
    .execute(write)
    .await?;
    Ok(())
}
