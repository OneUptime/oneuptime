//! On-call SMS messages and calls that are held back, because their person had as many as their
//! project allows within a few minutes, and the one summary that goes out in their place: what
//! the notification of each page says of it, and so does its line in the log of messages.
//!
//! The Dashboard reads these sentences back, to say them in the reader's language
//! (`OnCallHeldLine.ts`). Whoever changes one changes its reader with it.

use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, PgService};
use sqlx::{AssertSqlSafe, PgConnection, PgPool};
use uuid::Uuid;

use crate::email_log::clip_text;
use crate::notification_records::record_provider_report;

/// The status of a notification that waits for its summary, and of its line in the log.
pub const HELD: &str = "Held";

/// The status of one that a summary told of.
pub const SENT_IN_SUMMARY: &str = "Sent in Summary";

/// The status of one that no summary has to tell of.
const SKIPPED: &str = "Skipped";

/// The most characters a line holds.
const LONGEST_LINE: usize = 500;

/// How the first sentence of a line ends, which says why its page was held.
const REASON_ENDS: &str = " min). ";

/// What follows it while a summary that did not go out is tried again; the moment of the next try
/// and what the last one came to follow.
const NOT_SENT_YET: &str = "Its summary was not sent yet. OneUptime tries again soon after ";

/// What ends the line of a page that no summary had to tell of any more.
pub const NOT_NEEDED: &str =
    "Nobody needed it any more once its summary was due, so it was not sent.";

/// A channel whose messages to one person are limited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LimitedChannel {
    Sms,
    Call,
}

impl LimitedChannel {
    pub const ALL: [Self; 2] = [Self::Sms, Self::Call];

    /// Its name, which a summary keeps (`ou_page_summaries.channel`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sms => "SMS",
            Self::Call => "Call",
        }
    }

    pub fn of_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|channel| channel.name() == name)
    }

    /// The log its messages are in.
    pub const fn log_table(self) -> &'static str {
        match self {
            Self::Sms => "SmsLog",
            Self::Call => "CallLog",
        }
    }
}

fn moment(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

fn pages(count: usize) -> String {
    match count {
        1 => "1 page".to_owned(),
        _ => format!("{count} pages"),
    }
}

/// What the notification of a held page says until its summary is `due`: its person had
/// `most` messages of the `channel` within `minutes`.
pub fn held_line(
    channel: LimitedChannel,
    (most, minutes): (i32, i32),
    due: DateTime<Utc>,
) -> String {
    let reason = format!(
        "{} held, as this person had reached the project's limit ({most} in {minutes}{REASON_ENDS}",
        channel.name()
    );
    HeldBecame::Waiting { due }.line(&reason)
}

/// What became of a page that was held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldBecame<'a> {
    /// Its summary is still to go out.
    Waiting { due: DateTime<Utc> },
    /// Its summary did not go out, and is `due` again: what the last try came to.
    NotSentYet { due: DateTime<Utc>, why: &'a str },
    /// A summary told of it, and of so many pages in all.
    SentInSummary { at: DateTime<Utc>, pages: usize },
    /// The same by email: the person had no number left that it could go to.
    SentByEmail { at: DateTime<Utc>, pages: usize },
    /// All that was held was about one record, so its page went out itself.
    SentItself { at: DateTime<Utc> },
    /// Nobody needed it any more once its summary was due.
    NotNeeded,
    /// Its summary did not go out, or did not arrive: what the log says of that.
    NotDelivered(&'a str),
    /// The call with its summary was not picked up: how it ended.
    NotAnswered(&'a str),
}

impl HeldBecame<'_> {
    /// The status its notification has.
    pub const fn status(&self) -> &'static str {
        match self {
            Self::Waiting { .. } | Self::NotSentYet { .. } => HELD,
            Self::SentInSummary { .. } | Self::SentByEmail { .. } => SENT_IN_SUMMARY,
            Self::SentItself { .. } | Self::NotNeeded => SKIPPED,
            Self::NotDelivered(_) => "Error",
            Self::NotAnswered(_) => "Not Answered",
        }
    }

    /// The status its line in the log has. How the one call ended that stood for all is said on
    /// that call's own.
    pub const fn log_status(&self) -> &'static str {
        match self {
            Self::NotAnswered(_) => SENT_IN_SUMMARY,
            _ => self.status(),
        }
    }

    /// The line that follows `line`: the sentence that says why the page was held stays.
    pub fn line(&self, line: &str) -> String {
        let became = match *self {
            Self::Waiting { due } => {
                format!("It goes out in one summary soon after {}.", moment(due))
            }
            Self::NotSentYet { due, why } => {
                format!("{NOT_SENT_YET}{}. Last try: {why}", moment(due))
            }
            Self::SentInSummary { at, pages: count } => format!(
                "It went out at {}, in one summary of {}.",
                moment(at),
                pages(count)
            ),
            Self::SentByEmail { at, pages: count } => format!(
                "It went out by email at {}, in one summary of {}, as OneUptime had no phone number left to reach this person on.",
                moment(at),
                pages(count)
            ),
            Self::SentItself { at } => format!(
                "There was nothing else to sum up, so the page itself went out at {}.",
                moment(at)
            ),
            Self::NotNeeded => NOT_NEEDED.to_owned(),
            Self::NotDelivered(why) => format!("Its summary was not delivered. {why}"),
            Self::NotAnswered(how) => format!("It went out in one summary. {how}"),
        };
        let line = match line.split_once(REASON_ENDS) {
            Some((reason, _)) => format!("{reason}{REASON_ENDS}{became}"),
            None => became,
        };
        clip_text(&line, LONGEST_LINE)
    }
}

/// Whether the summary of a held page did not go out so far, and is tried again.
pub fn is_summary_not_sent_yet(status: &str, line: Option<&str>) -> bool {
    status == HELD && line.is_some_and(|line| line.contains(NOT_SENT_YET))
}

/// The pages a summary told of, by the notification it is logged with, each with its status and
/// its line; none when `notification` is no summary's.
async fn told_with(
    pool: &PgPool,
    notification: Uuid,
) -> Result<Vec<(Uuid, String, String)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT told."notification_id", n."status", n."statusMessage"
           FROM public."ou_held_notifications" AS carrier
           JOIN public."ou_held_notifications" AS told
             ON told."summary_id" = carrier."summary_id"
            AND told."sent_with" = carrier."notification_id"
           JOIN "UserOnCallLogTimeline" AS n
             ON n."_id" = told."notification_id" AND n."deletedAt" IS NULL
           WHERE carrier."notification_id" = $1 AND carrier."sent_with" = $1"#,
    )
    .bind(notification)
    .fetch_all(pool)
    .await
}

/// Writes what a provider reports of the message logged with `notification` on every page it
/// told of, where that message was a summary: `None` where it was a page of its own. Whether
/// anything was written.
///
/// # Errors
///
/// The database's.
pub async fn record_report_of_summary(
    pool: &PgPool,
    service: &PgService,
    notification: Uuid,
    (status, line): (&str, &str),
) -> Result<Option<bool>, DbError> {
    let told = told_with(pool, notification)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
    if told.is_empty() {
        return Ok(None);
    }
    let (became, from): (_, &[&str]) = match status {
        "Error" => (HeldBecame::NotDelivered(line), &[HELD, SENT_IN_SUMMARY]),
        "Not Answered" => (HeldBecame::NotAnswered(line), &[HELD, SENT_IN_SUMMARY]),
        // It arrived, though its sender does not know yet that it was taken.
        _ => {
            let (at, pages) = (Utc::now(), told.len());
            (HeldBecame::SentInSummary { at, pages }, &[HELD])
        }
    };
    let (mut lines, mut is_news) = (Vec::new(), false);
    for (id, stands, says) in told {
        let line = became.line(&says);
        if record_provider_report(service, id, became.status(), &line, from).await? {
            is_news = true;
            lines.push((id, line));
        } else if stands == became.status() {
            // A provider repeats a report that broke off halfway: this one was written then.
            lines.push((id, says));
        }
    }
    let told = async {
        let mut write = pool.begin().await?;
        for channel in LimitedChannel::ALL {
            write_in_log(&mut write, channel, became, &lines).await?;
        }
        write_on_pages(&mut write, &lines).await?;
        write.commit().await
    };
    told.await
        .map_err(|error: sqlx::Error| DbError::Database(error.to_string()))?;
    Ok(Some(is_news))
}

/// Writes what `became` of the pages `held`, each with its line, on their notifications that are
/// still held, and wherever else it says that they are: on the log of their `channel`, on the
/// page, and on the line of its run. All of it, once `write` is committed. The notifications it
/// was written on.
///
/// # Errors
///
/// The database's.
pub async fn write_became(
    write: &mut PgConnection,
    channel: LimitedChannel,
    held: &[(Uuid, &str)],
    became: HeldBecame<'_>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    write_while(write, channel, held, became, HELD).await
}

/// Writes on the pages `ended`, each with its line, that they wait for a summary again, which is
/// `due`: nobody had needed them any more, and now somebody does.
///
/// # Errors
///
/// The database's.
pub async fn write_held_again(
    write: &mut PgConnection,
    channel: LimitedChannel,
    ended: &[(Uuid, &str)],
    due: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let was = HeldBecame::NotNeeded.status();
    write_while(write, channel, ended, HeldBecame::Waiting { due }, was).await?;
    Ok(())
}

/// Has the pages of `notifications` that were held, and their runs' lines, say what became of
/// them meanwhile: whoever pages somebody writes there that the page is held only once it is, and
/// its summary may have gone out in between.
///
/// # Errors
///
/// The database's.
pub async fn catch_up_pages(pool: &PgPool, notifications: &[Uuid]) -> Result<(), sqlx::Error> {
    let lines: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", "statusMessage" FROM "UserOnCallLogTimeline"
           WHERE "_id" = ANY($1) AND "status" <> $2 AND "deletedAt" IS NULL"#,
    )
    .bind(notifications)
    .bind(HELD)
    .fetch_all(pool)
    .await?;
    if lines.is_empty() {
        return Ok(());
    }
    let mut write = pool.begin().await?;
    write_on_pages(&mut write, &lines).await?;
    write.commit().await
}

/// Writes what `became` of the pages `held` on their notifications whose status `was` this, and
/// wherever else it says how they stand.
async fn write_while(
    write: &mut PgConnection,
    channel: LimitedChannel,
    held: &[(Uuid, &str)],
    became: HeldBecame<'_>,
    was: &str,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let (ids, lines): (Vec<Uuid>, Vec<String>) = held
        .iter()
        .map(|(id, line)| (*id, became.line(line)))
        .unzip();
    let written: Vec<(Uuid, String)> = sqlx::query_as(
        r#"UPDATE "UserOnCallLogTimeline" AS n
           SET "status" = $1, "statusMessage" = became."line", "version" = n."version" + 1,
               "updatedAt" = clock_timestamp()
           FROM UNNEST($2::uuid[], $3::text[]) AS became("id", "line")
           WHERE n."_id" = became."id" AND n."status" = $4 AND n."deletedAt" IS NULL
           RETURNING n."_id", became."line""#,
    )
    .bind(became.status())
    .bind(&ids)
    .bind(&lines)
    .bind(was)
    .fetch_all(&mut *write)
    .await?;
    write_in_log(&mut *write, channel, became, &written).await?;
    write_on_pages(write, &written).await?;
    Ok(written.into_iter().map(|(id, _)| id).collect())
}

/// Writes the line of each held notification on its page, and on the run's line that paged its
/// person, while these say of the same message that it was held.
async fn write_on_pages(
    write: &mut PgConnection,
    lines: &[(Uuid, String)],
) -> Result<(), sqlx::Error> {
    let (ids, lines): (Vec<Uuid>, Vec<&str>) =
        lines.iter().map(|(id, line)| (*id, line.as_str())).unzip();
    for (table, named_as) in [
        ("UserOnCallLog", "userNotificationLogId"),
        (
            "OnCallDutyPolicyExecutionLogTimeline",
            "onCallDutyPolicyExecutionLogTimelineId",
        ),
    ] {
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "{table}" AS page
               SET "statusMessage" = became."line", "version" = page."version" + 1,
                   "updatedAt" = NOW()
               FROM UNNEST($1::uuid[], $2::text[]) AS became("id", "line")
               JOIN "UserOnCallLogTimeline" AS n ON n."_id" = became."id"
               WHERE page."_id" = n."{named_as}"
                 AND starts_with(page."statusMessage", split_part(became."line", $3, 1) || $3)
                 AND page."statusMessage" <> became."line""#
        )))
        .bind(&ids)
        .bind(&lines)
        .bind(REASON_ENDS)
        .execute(&mut *write)
        .await?;
    }
    Ok(())
}

/// Writes what `became` of held pages, each with its line, on their lines in the log of their
/// `channel`: those that say what became of a held page, not that of the summary itself.
async fn write_in_log(
    write: &mut PgConnection,
    channel: LimitedChannel,
    became: HeldBecame<'_>,
    lines: &[(Uuid, String)],
) -> Result<(), sqlx::Error> {
    if lines.is_empty() {
        return Ok(());
    }
    let (ids, lines): (Vec<Uuid>, Vec<&str>) =
        lines.iter().map(|(id, line)| (*id, line.as_str())).unzip();
    let table = channel.log_table();
    sqlx::query(AssertSqlSafe(format!(
        r#"UPDATE "{table}" AS log
           SET "status" = $1, "statusMessage" = became."line",
               "version" = log."version" + 1, "updatedAt" = NOW()
           FROM UNNEST($2::uuid[], $3::text[]) AS became("id", "line")
           WHERE log."userOnCallLogTimelineId" = became."id"
             AND log."status" IN ('{HELD}', '{SENT_IN_SUMMARY}', '{SKIPPED}')
             AND (log."status", log."statusMessage") IS DISTINCT FROM ($1, became."line")"#
    )))
    .bind(became.log_status())
    .bind(&ids)
    .bind(&lines)
    .execute(write)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn a_line_keeps_why_its_page_was_held() -> Result<(), Box<dyn std::error::Error>> {
        let at = Utc
            .with_ymd_and_hms(2026, 12, 29, 14, 5, 42)
            .single()
            .ok_or("no such time")?;
        let held = held_line(LimitedChannel::Sms, (10, 5), at);
        assert_eq!(
            held,
            "SMS held, as this person had reached the project's limit (10 in 5 min). It goes out in one summary soon after 2026-12-29 14:05 UTC."
        );
        let told = HeldBecame::SentInSummary { at, pages: 12 };
        let line = told.line(&held);
        assert_eq!(told.status(), "Sent in Summary");
        assert_eq!(
            line,
            "SMS held, as this person had reached the project's limit (10 in 5 min). It went out at 2026-12-29 14:05 UTC, in one summary of 12 pages."
        );
        // What its provider reports of the summary later takes the place of that.
        let undelivered = HeldBecame::NotDelivered("Delivery status: Undelivered.");
        assert_eq!(
            undelivered.line(&line),
            "SMS held, as this person had reached the project's limit (10 in 5 min). Its summary was not delivered. Delivery status: Undelivered."
        );
        Ok(())
    }

    #[test]
    fn a_line_says_when_a_summary_that_did_not_go_out_is_tried_again() {
        let due = DateTime::UNIX_EPOCH;
        let held = held_line(LimitedChannel::Sms, (10, 5), due);
        let why = "Error sending SMS.";
        let not_sent_yet = HeldBecame::NotSentYet { due, why };
        let line = not_sent_yet.line(&held);
        assert_eq!(
            line,
            "SMS held, as this person had reached the project's limit (10 in 5 min). Its summary was not sent yet. OneUptime tries again soon after 1970-01-01 00:00 UTC. Last try: Error sending SMS."
        );
        assert_eq!(not_sent_yet.status(), HELD);
        assert!(is_summary_not_sent_yet(HELD, Some(&line)));
        assert!(!is_summary_not_sent_yet(HELD, Some(&held)));
        assert!(!is_summary_not_sent_yet(HELD, None));
        assert!(!is_summary_not_sent_yet("Error", Some(&line)));
        // The next try begins with the same reason.
        let told = HeldBecame::SentInSummary { at: due, pages: 2 };
        assert_eq!(told.line(&line), told.line(&held));
    }

    #[test]
    fn a_line_fits_its_column() {
        let held = held_line(LimitedChannel::Call, (5, 5), DateTime::UNIX_EPOCH);
        let why = "a provider's own words ".repeat(40);
        let line = HeldBecame::NotDelivered(&why).line(&held);
        assert!(line.starts_with("Call held, as this person had reached the project's limit (5 in 5 min). Its summary was not delivered. a provider's"), "{line}");
        assert!(line.chars().count() <= LONGEST_LINE);
    }

    #[test]
    fn a_line_nobody_can_read_back_still_says_what_became_of_the_page() {
        assert_eq!(
            HeldBecame::NotNeeded.line("Something else."),
            "Nobody needed it any more once its summary was due, so it was not sent."
        );
    }
}
