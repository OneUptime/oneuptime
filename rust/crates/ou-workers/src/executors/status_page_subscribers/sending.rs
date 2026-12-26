//! How far a notification to the subscribers of status pages has come, as the database keeps it
//! (#18834). A run that ends before everybody was told leaves it there, and the next one goes on
//! from it, on whichever server. After one that fell short it stays, for Retry.

use super::delivery_record::{Channel, PageDelivery};
use super::{JobMetadata, SubscriberNotificationJobKind, SUBSCRIBER_BATCH_SIZE};
use ou_db_pg::announce_update;
use ou_model_hooks::resource_defaults::{
    INCIDENT_RESEND_ALL_QUEUED_MESSAGE, POSTMORTEM_HIDDEN_INCIDENT_MESSAGE,
    POSTMORTEM_QUEUED_MESSAGE, SUBSCRIBERS_ALL_AGAIN_QUEUED_MESSAGE,
    SUBSCRIBER_UPDATE_QUEUED_MESSAGE,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use uuid::Uuid;

/// How long a turn has a sending after it last wrote something down. Then another may take it.
const LEASE: Duration = Duration::from_secs(2 * 60);

/// How many days a notification that fell short waits for its Retry.
const DAYS_KEPT: i32 = 30;

/// What Retry does while it is known who was sent a notification.
pub(super) const RETRY_GOES_ON: &str =
    "Retry sends it only to the subscribers who were not sent it yet.";

/// What it does when that is not known any more.
const RETRY_STARTS_OVER: &str =
    "Retry sends it again to every status page, including the subscribers who already got it.";

/// The same for a new incident, whose record names the pages that were told.
const RETRY_STARTS_OVER_ON_PAGES: &str =
    "Retry sends it again to the status pages that were not sent it in full, including the subscribers who already got it.";

/// The notification a sending is of: the record it is about, and what of it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Notification {
    pub(super) meta: JobMetadata,
    pub(super) id: Uuid,
    pub(super) project_id: Uuid,
}

/// How far a notification has come on one status page. Its subscribers are told in the order of
/// their ids.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Place {
    /// What was sent there, and what failed.
    pub(super) told: PageDelivery,
    /// The last subscriber whose turn came.
    pub(super) after: Option<Uuid>,
    /// Those up to that one whose messages had not ended yet.
    pub(super) open: BTreeSet<Uuid>,
    /// Nobody comes after that one.
    pub(super) is_at_the_end: bool,
}

impl Place {
    /// Every subscriber had their turn.
    pub(super) fn has_ended(&self) -> bool {
        self.is_at_the_end && self.open.is_empty()
    }

    /// Every subscriber was told.
    pub(super) fn is_told(&self) -> bool {
        self.has_ended() && !self.told.has_failures()
    }
}

/// How far a notification has come on each status page.
pub(super) type Progress = BTreeMap<Uuid, Place>;

/// A message: the page, the subscriber, and the channel it goes on.
pub(super) type MessageTo = (Uuid, Uuid, Channel);

/// What a turn writes down.
#[derive(Debug, Clone, Default)]
pub(super) struct News {
    pub(super) progress: Progress,
    /// The messages that failed since it last did (`true`), and those that failed before and are
    /// not missing any more.
    pub(super) missed: BTreeMap<MessageTo, bool>,
    /// Somebody had their turn.
    pub(super) has_come_on: bool,
}

/// What the record of a notification says after a turn.
#[derive(Debug, Clone)]
pub(super) struct Said<'a> {
    pub(super) message: &'a str,
    /// Of a new incident, the pages that were told in full.
    pub(super) told_pages: Option<Vec<String>>,
}

/// How a sending stands once a turn has written it down.
#[derive(Debug, Clone, Copy)]
enum Stands {
    /// The turn goes on.
    Held,
    /// It waits this long for its next turn.
    Waits(Duration),
    /// It has ended, and Retry goes on from here.
    Ended,
    /// It has ended, and there is nothing to go on from.
    Over,
}

/// A sending that a turn has.
#[derive(Debug, Clone, Copy)]
pub(super) struct Held {
    id: Uuid,
    holder: Uuid,
    /// 1 when the notification is first sent, and one more with each Retry.
    pub(super) round: i32,
    /// The turns in a row that told nobody and were cut off or could not go on, with this one.
    pub(super) tries: i32,
}

type HeldRow = (Uuid, i32, i32, Json<Progress>);

/// What became of claiming a notification.
pub(super) enum Claimed {
    /// This turn has it, with how far it has come.
    Held(Held, Progress),
    /// Its record is not as it was read any more.
    Changed,
    /// A turn has it still.
    Busy,
}

/// Claims the notification that waits, as it was at `version`, and begins its next round: with
/// everybody when nobody was told yet or it `starts_over`, else with those who were not.
pub(super) async fn claim(
    pool: &PgPool,
    of: Notification,
    version: i32,
    starts_over: bool,
) -> Result<Claimed, sqlx::Error> {
    let JobMetadata {
        table,
        status_col,
        msg_col,
        claimed_at_col,
        also_skip_update_col,
        ..
    } = of.meta;
    let mut tx = pool.begin().await?;
    let claimed_at = claimed_at_col
        .map(|column| format!(r#""{column}" = NOW(),"#))
        .unwrap_or_default();
    let claimed = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{table}"
           SET "{status_col}" = 'InProgress', "{msg_col}" = NULL, {claimed_at}
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "version" = $2 AND "{status_col}" = 'Pending'
             AND "deletedAt" IS NULL"#
    )))
    .bind(of.id)
    .bind(version)
    .execute(&mut *tx)
    .await?;
    if claimed.rows_affected() == 0 {
        return Ok(Claimed::Changed);
    }
    if starts_over {
        forget(&mut tx, of).await?;
    }
    let holder = Uuid::new_v4();
    let held: Option<HeldRow> = sqlx::query_as(
        r#"INSERT INTO public."ou_subscriber_sendings" AS kept
               ("id", "project_id", "record_table", "status_column", "record_id", "holder",
                "free_at")
           VALUES ($1, $2, $3, $4, $5, $6, now() + make_interval(secs => $7))
           ON CONFLICT ("record_table", "status_column", "record_id") DO UPDATE
           SET "round" = kept."round" + 1, "tries" = 1, "ended_at" = NULL,
               "holder" = EXCLUDED."holder", "free_at" = EXCLUDED."free_at"
           WHERE kept."free_at" <= now()
           RETURNING "id", "round", "tries", "progress""#,
    )
    .bind(Uuid::new_v4())
    .bind(of.project_id)
    .bind(table)
    .bind(status_col)
    .bind(of.id)
    .bind(holder)
    .bind(LEASE.as_secs_f64())
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id, round, tries, Json(progress))) = held else {
        return Ok(Claimed::Busy);
    };
    // Whoever is told of a note now is told what it says now. After a Retry some were told before.
    if let Some((update_status, update_message)) = also_skip_update_col.filter(|_| round == 1) {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}"
               SET "{update_status}" = 'Skipped',
                   "{update_message}" = 'Covered by original note notification.',
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "{update_status}" = 'Pending'"#
        )))
        .bind(of.id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    let held = Held {
        id,
        holder,
        round,
        tries,
    };
    Ok(Claimed::Held(held, progress))
}

/// Takes the sending of a notification that is under way. `None` when a turn has it still, or it
/// is over.
pub(super) async fn take(
    pool: &PgPool,
    of: Notification,
) -> Result<Option<(Held, Progress)>, sqlx::Error> {
    let holder = Uuid::new_v4();
    let held: Option<HeldRow> = sqlx::query_as(
        r#"UPDATE public."ou_subscriber_sendings"
           SET "holder" = $4, "free_at" = now() + make_interval(secs => $5),
               "tries" = "tries" + 1
           WHERE "record_table" = $1 AND "status_column" = $2 AND "record_id" = $3
             AND "ended_at" IS NULL AND "free_at" <= now()
           RETURNING "id", "round", "tries", "progress""#,
    )
    .bind(of.meta.table)
    .bind(of.meta.status_col)
    .bind(of.id)
    .bind(holder)
    .bind(LEASE.as_secs_f64())
    .fetch_optional(pool)
    .await?;
    Ok(held.map(|(id, round, tries, Json(progress))| {
        let held = Held {
            id,
            holder,
            round,
            tries,
        };
        (held, progress)
    }))
}

/// Forgets how far the notification came, so that its next round tells everybody.
pub(super) async fn forget(
    connection: &mut PgConnection,
    of: Notification,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"DELETE FROM public."ou_subscriber_sendings"
           WHERE "record_table" = $1 AND "status_column" = $2 AND "record_id" = $3
             AND "free_at" <= now()"#,
    )
    .bind(of.meta.table)
    .bind(of.meta.status_col)
    .bind(of.id)
    .execute(connection)
    .await?;
    Ok(())
}

impl Held {
    /// Writes down how far the turn has come, and keeps the sending with it. `false` when the
    /// turn has it no more; nothing is written then.
    pub(super) async fn keep(&self, pool: &PgPool, news: &News) -> Result<bool, sqlx::Error> {
        let mut tx = pool.begin().await?;
        if !self.write(&mut tx, news, Stands::Held).await? {
            return Ok(false);
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Ends the turn before everybody had theirs: the sending waits `rest` for its next one.
    pub(super) async fn pause(
        &self,
        pool: &PgPool,
        of: Notification,
        news: &News,
        rest: Duration,
        said: Said<'_>,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = pool.begin().await?;
        if !self.write(&mut tx, news, Stands::Waits(rest)).await? {
            return Ok(false);
        }
        say(&mut tx, of, "InProgress", said).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Ends the sending with `status`. `can_go_on`: Retry tells those who were not told; else it
    /// tells everybody.
    pub(super) async fn end(
        &self,
        pool: &PgPool,
        of: Notification,
        news: &News,
        (status, can_go_on): (&str, bool),
        said: Said<'_>,
    ) -> Result<bool, sqlx::Error> {
        let stands = if can_go_on {
            Stands::Ended
        } else {
            Stands::Over
        };
        let mut tx = pool.begin().await?;
        if !self.write(&mut tx, news, stands).await? {
            return Ok(false);
        }
        let is_said = say(&mut tx, of, status, said).await?;
        tx.commit().await?;
        if is_said {
            let columns = [of.meta.status_col, of.meta.msg_col];
            announce_update(of.meta.table, &[of.id], &columns).await;
        }
        Ok(true)
    }

    /// Whether the turn still has the sending. If so, it is written down.
    async fn write(
        &self,
        connection: &mut PgConnection,
        news: &News,
        stands: Stands,
    ) -> Result<bool, sqlx::Error> {
        // A turn whose time was up before it told anybody did nothing wrong.
        let is_well = news.has_come_on || matches!(stands, Stands::Waits(Duration::ZERO));
        let free_in = match stands {
            Stands::Held => LEASE,
            Stands::Waits(rest) => rest,
            Stands::Ended => Duration::ZERO,
            Stands::Over => {
                let gone = sqlx::query(
                    r#"DELETE FROM public."ou_subscriber_sendings"
                       WHERE "id" = $1 AND "holder" = $2"#,
                )
                .bind(self.id)
                .bind(self.holder)
                .execute(connection)
                .await?;
                return Ok(gone.rows_affected() > 0);
            }
        };
        let written = sqlx::query(
            r#"UPDATE public."ou_subscriber_sendings"
               SET "progress" = $3,
                   "tries" = CASE WHEN $4 THEN 0 ELSE "tries" END,
                   "holder" = CASE WHEN $5 THEN "holder" END,
                   "free_at" = now() + make_interval(secs => $6),
                   "ended_at" = CASE WHEN $7 THEN now() END
               WHERE "id" = $1 AND "holder" = $2"#,
        )
        .bind(self.id)
        .bind(self.holder)
        .bind(Json(&news.progress))
        .bind(is_well)
        .bind(matches!(stands, Stands::Held))
        .bind(free_in.as_secs_f64())
        .bind(matches!(stands, Stands::Ended))
        .execute(&mut *connection)
        .await?;
        if written.rows_affected() == 0 {
            return Ok(false);
        }
        self.write_missed(connection, &news.missed).await?;
        Ok(true)
    }

    async fn write_missed(
        &self,
        connection: &mut PgConnection,
        news: &BTreeMap<MessageTo, bool>,
    ) -> Result<(), sqlx::Error> {
        const FAILED: &str = r#"INSERT INTO public."ou_subscriber_messages_missed"
                   ("sending_id", "page_id", "subscriber_id", "channel", "round")
               SELECT $1, message.page, message.subscriber, message.channel, $2
               FROM unnest($3::uuid[], $4::uuid[], $5::text[])
                   AS message(page, subscriber, channel)
               ON CONFLICT ("sending_id", "page_id", "subscriber_id", "channel")
               DO UPDATE SET "round" = EXCLUDED."round""#;
        const NOT_MISSING: &str = r#"DELETE FROM public."ou_subscriber_messages_missed" missed
               USING unnest($3::uuid[], $4::uuid[], $5::text[])
                   AS message(page, subscriber, channel)
               WHERE missed."sending_id" = $1 AND missed."round" < $2
                 AND missed."page_id" = message.page
                 AND missed."subscriber_id" = message.subscriber
                 AND missed."channel" = message.channel"#;
        for (sql, has_failed) in [(FAILED, true), (NOT_MISSING, false)] {
            let messages: Vec<&MessageTo> = news
                .iter()
                .filter(|(_, failed)| **failed == has_failed)
                .map(|(message, _)| message)
                .collect();
            if messages.is_empty() {
                continue;
            }
            let pages: Vec<Uuid> = messages.iter().map(|(page, _, _)| *page).collect();
            let subscribers: Vec<Uuid> = messages.iter().map(|(_, id, _)| *id).collect();
            let channels: Vec<&str> = messages.iter().map(|(_, _, on)| on.key()).collect();
            sqlx::query(sql)
                .bind(self.id)
                .bind(self.round)
                .bind(pages)
                .bind(subscribers)
                .bind(channels)
                .execute(&mut *connection)
                .await?;
        }
        Ok(())
    }

    /// The next subscribers of `page` after `after` whom an earlier round did not reach, and the
    /// channels their messages failed on.
    pub(super) async fn missed_before(
        &self,
        pool: &PgPool,
        page: Uuid,
        after: Option<Uuid>,
    ) -> Result<Vec<(Uuid, Vec<Channel>)>, sqlx::Error> {
        let missed: Vec<(Uuid, Vec<String>)> = sqlx::query_as(
            r#"SELECT "subscriber_id", array_agg("channel")
               FROM public."ou_subscriber_messages_missed"
               WHERE "sending_id" = $1 AND "page_id" = $2 AND "round" < $3
                 AND ($4::uuid IS NULL OR "subscriber_id" > $4)
               GROUP BY "subscriber_id"
               ORDER BY "subscriber_id"
               LIMIT $5"#,
        )
        .bind(self.id)
        .bind(page)
        .bind(self.round)
        .bind(after)
        .bind(SUBSCRIBER_BATCH_SIZE)
        .fetch_all(pool)
        .await?;
        let missed = missed.into_iter().map(|(subscriber, channels)| {
            let channels = channels.iter().filter_map(|key| Channel::of_key(key));
            (subscriber, channels.collect())
        });
        Ok(missed.collect())
    }

    /// All the messages to subscribers of `page` that failed, in whichever round.
    pub(super) async fn missed_on(
        &self,
        pool: &PgPool,
        page: Uuid,
    ) -> Result<BTreeSet<(Uuid, Channel)>, sqlx::Error> {
        let missed: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "subscriber_id", "channel" FROM public."ou_subscriber_messages_missed"
               WHERE "sending_id" = $1 AND "page_id" = $2"#,
        )
        .bind(self.id)
        .bind(page)
        .fetch_all(pool)
        .await?;
        let missed = missed
            .iter()
            .filter_map(|(subscriber, key)| Some((*subscriber, Channel::of_key(key)?)));
        Ok(missed.collect())
    }
}

/// Whether a notification that waits with this message is for everybody, whoever was told before:
/// it has a new text, or somebody asked for that.
pub(super) fn asks_for_everybody(message: Option<&str>) -> bool {
    let queued = [
        SUBSCRIBERS_ALL_AGAIN_QUEUED_MESSAGE,
        INCIDENT_RESEND_ALL_QUEUED_MESSAGE,
        SUBSCRIBER_UPDATE_QUEUED_MESSAGE,
        POSTMORTEM_QUEUED_MESSAGE,
    ];
    message.is_some_and(|message| queued.contains(&message))
}

/// What stands on a notification that ended for `reason` before everybody was told: there is
/// nothing to tell any more.
pub(super) fn cut_short_message(reason: &str, sent: u64) -> String {
    match sent {
        0 => reason.to_owned(),
        // The update that shows the incident knows by these words that the postmortem waits for it.
        _ if reason == POSTMORTEM_HIDDEN_INCIDENT_MESSAGE => reason.to_owned(),
        1 => format!("{reason} 1 message was sent before."),
        _ => format!("{reason} {sent} messages were sent before."),
    }
}

/// Writes what the record of the notification says, unless it is not being sent any more: somebody
/// queued it again meanwhile. Whether it was.
async fn say(
    connection: &mut PgConnection,
    of: Notification,
    status: &str,
    said: Said<'_>,
) -> Result<bool, sqlx::Error> {
    let JobMetadata {
        table,
        status_col,
        msg_col,
        claimed_at_col,
        ..
    } = of.meta;
    // A server of the release before calls one stuck that was claimed long ago.
    let claimed_at = claimed_at_col
        .filter(|_| status == "InProgress")
        .map(|column| format!(r#""{column}" = NOW(),"#))
        .unwrap_or_default();
    let told_pages = said
        .told_pages
        .as_ref()
        .map_or("", |_| r#""statusPagesNotifiedOnCreation" = $4,"#);
    let sql = format!(
        r#"UPDATE "{table}"
           SET "{status_col}" = $2, "{msg_col}" = $3, {claimed_at} {told_pages}
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "{status_col}" = 'InProgress' AND "deletedAt" IS NULL"#
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(of.id)
        .bind(status)
        .bind(said.message);
    if let Some(pages) = said.told_pages {
        query = query.bind(json!(pages));
    }
    Ok(query.execute(connection).await?.rows_affected() > 0)
}

/// Removes what no Retry goes on from any more: the sendings of records that are gone, those of
/// notifications that a server of the release before has sent since, and those that ended long
/// ago, whose Retry begins with everybody again.
pub(crate) async fn remove_old_sendings(pool: &PgPool) -> Result<(), sqlx::Error> {
    for kind in SubscriberNotificationJobKind::ALL {
        let JobMetadata {
            table,
            status_col,
            msg_col,
            ..
        } = kind.meta();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"DELETE FROM public."ou_subscriber_sendings" kept
               WHERE kept."record_table" = $1 AND kept."status_column" = $2
                 AND NOT EXISTS (
                     SELECT 1 FROM "{table}" it
                     WHERE it."_id" = kept."record_id" AND it."deletedAt" IS NULL
                       AND it."{status_col}" IS DISTINCT FROM 'Success')"#
        )))
        .bind(table)
        .bind(status_col)
        .execute(pool)
        .await?;
        let starts_over = if kind == SubscriberNotificationJobKind::IncidentCreated {
            RETRY_STARTS_OVER_ON_PAGES
        } else {
            RETRY_STARTS_OVER
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"WITH old AS (
                   DELETE FROM public."ou_subscriber_sendings"
                   WHERE "record_table" = $1 AND "status_column" = $2
                     AND "ended_at" < now() - make_interval(days => $3)
                   RETURNING "record_id")
               UPDATE "{table}" it
               SET "{msg_col}" = replace(it."{msg_col}", $4, $5)
               FROM old
               WHERE it."_id" = old."record_id" AND it."{status_col}" = 'Failed'"#
        )))
        .bind(table)
        .bind(status_col)
        .bind(DAYS_KEPT)
        .bind(RETRY_GOES_ON)
        .bind(starts_over)
        .execute(pool)
        .await?;
    }
    Ok(())
}
