//! What keeps an alert storm from sending one person message after message: a project may say how
//! many SMS messages and calls its pages send a person within a few minutes. Further ones are
//! held, and one summary goes out in their place ([`super::summary`]). Escalation, acknowledging
//! and every other channel go on as ever.
//!
//! What is held is decided while the notifications of a page are written, in their transaction,
//! and one page of a person after the other: servers that page somebody at the same time count
//! each other's messages. The database alone counts them. A limit that cannot be read, a count
//! that fails or takes too long, and summaries that do not go out hold no page: it goes out.

use super::delivery::{FirstLine, NotificationToSend};
use super::{fit, DispatchChannel, LiveNotificationDispatcher, LoadedPageRow};
use crate::paging_feed::text::STEP_NOTIFICATION_SENT;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::announce_insert;
use ou_notifications::held_messages::{catch_up_pages, held_line, LimitedChannel, HELD};
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, Connection, PgConnection, PgPool};
use uuid::Uuid;

/// How long a page waits for the count of another page of the same person.
const WAITS_FOR_ITS_TURN: &str = "5s";

/// How long a summary may be due before a server begins it, and how long a try at it may take.
/// After that none goes out, and nothing more is held.
const LATE_AFTER_MINUTES: i32 = 3;

/// How far back a message is looked for that is still on its way: longer than one that did not go
/// out is tried again (`policy_runs::user_on_call_pending`).
const ON_THEIR_WAY_FOR_HOURS: i32 = 26;

/// How many messages of each channel a project lets its pages send a person, and within how many
/// minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Limit {
    pub(super) sms: i32,
    pub(super) calls: i32,
    pub(super) minutes: i32,
}

/// The same as a project has it, with the severities that it chose to get through.
type LimitRow = (i32, i32, i32, Option<Json<Vec<Uuid>>>);

/// What a page may send now of one channel, and since when the messages count that keep back the
/// rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Room {
    now: usize,
    due: DateTime<Utc>,
}

/// The messages of a page that were held.
#[derive(Debug, Default)]
pub(crate) struct Held {
    notifications: Vec<Uuid>,
    logs: Vec<(LimitedChannel, Uuid)>,
    line: Option<String>,
}

/// The channel a method goes through, where its messages are limited.
pub(super) const fn limited(channel: DispatchChannel) -> Option<LimitedChannel> {
    match channel {
        DispatchChannel::Sms => Some(LimitedChannel::Sms),
        DispatchChannel::Call => Some(LimitedChannel::Call),
        _ => None,
    }
}

/// The channel, as a method of a person has it.
pub(crate) const fn channel_of(limited: LimitedChannel) -> DispatchChannel {
    match limited {
        LimitedChannel::Sms => DispatchChannel::Sms,
        LimitedChannel::Call => DispatchChannel::Call,
    }
}

impl Limit {
    const fn most(self, channel: LimitedChannel) -> i32 {
        match channel {
            LimitedChannel::Sms => self.sms,
            LimitedChannel::Call => self.calls,
        }
    }

    /// What a page may send at `now`, when the messages in `sent_at` went out within the limit's
    /// minutes, the newest first, and `wanted` more are to follow.
    fn room(
        self,
        channel: LimitedChannel,
        sent_at: &[DateTime<Utc>],
        wanted: usize,
        now: DateTime<Utc>,
    ) -> Room {
        let most = usize::try_from(self.most(channel)).unwrap_or_default();
        let go_out = most.saturating_sub(sent_at.len()).min(wanted);
        // The oldest of the last `most` messages makes room for the next once it is `minutes` old.
        let oldest = match most.saturating_sub(go_out).checked_sub(1) {
            Some(at) => sent_at.get(at).copied().unwrap_or(now),
            None => now,
        };
        Room {
            now: go_out,
            due: oldest + Duration::minutes(self.minutes.into()),
        }
    }
}

/// A severity of a project, in the order of the most severe first.
type RankedSeverity = (Uuid, bool);

/// Whether pages of `severity` always get through: `chosen` has it, or, where the project chose
/// none that is still there, none of the `ranked` that are in use is more severe. One that
/// nobody knows gets through.
fn gets_through(severity: Uuid, chosen: Option<&[Uuid]>, ranked: &[RankedSeverity]) -> bool {
    if let Some(chosen) = chosen {
        return chosen.contains(&severity);
    }
    let rank = |found: &dyn Fn(&RankedSeverity) -> bool| ranked.iter().position(found);
    let most_severe = rank(&|(_, is_archived)| !is_archived);
    match (rank(&|(id, _)| *id == severity), most_severe) {
        (Some(rank), Some(most_severe)) => rank <= most_severe,
        _ => true,
    }
}

impl Held {
    pub(super) fn has(&self, notification: Uuid) -> bool {
        self.notifications.contains(&notification)
    }

    /// With those of another rule of the same page.
    pub(crate) fn add(&mut self, other: Self) {
        self.notifications.extend(other.notifications);
        self.logs.extend(other.logs);
        self.line = other.line.or(self.line.take());
    }

    /// Has the page, which says by now that they are held, say what became of them meanwhile: their
    /// summary may have been due.
    pub(crate) async fn catch_up(&self, pool: &PgPool) {
        if self.notifications.is_empty() {
            return;
        }
        if let Err(error) = catch_up_pages(pool, &self.notifications).await {
            tracing::warn!(notifications = ?self.notifications, %error, "Could not look whether the summary of held on-call messages went out as their page was written");
        }
    }

    /// What the page says of them, and so does the run's line that pages its person; `None` when
    /// all of it goes out.
    pub(crate) fn line(&self) -> Option<&str> {
        self.line.as_deref()
    }

    /// Those of the `notifications` that go out now.
    pub(super) fn without(
        &self,
        mut notifications: Vec<NotificationToSend>,
    ) -> Vec<NotificationToSend> {
        notifications.retain(|sent| !self.has(sent.id));
        notifications
    }

    /// Tells whoever waits for new lines in the logs of the held ones, once they are stored.
    pub(super) async fn announce(&self) {
        for channel in LimitedChannel::ALL {
            let of_channel = self.logs.iter().filter(|(of, _)| *of == channel);
            let ids: Vec<Uuid> = of_channel.map(|(_, id)| *id).collect();
            if !ids.is_empty() {
                announce_insert(channel.log_table(), &ids).await;
            }
        }
    }
}

impl LiveNotificationDispatcher {
    /// How many messages the pages of its project send a person, where that limits
    /// `notifications` of `page`: never a test, a page that somebody sent by hand, or one of a
    /// severity that always gets through.
    pub(super) async fn limit_of(
        &self,
        page: &LoadedPageRow,
        notifications: &[NotificationToSend],
    ) -> Option<Limit> {
        let mut channels = notifications.iter().map(|sent| sent.target.channel);
        if page.is_test_page || !channels.any(|channel| limited(channel).is_some()) {
            return None;
        }
        self.read_limit(page).await.unwrap_or_else(|error| {
            tracing::warn!(
                user_on_call_log_id = %page.user_on_call_log_id,
                %error,
                "Could not read how many SMS messages and calls a project sends one person; the page goes out"
            );
            None
        })
    }

    async fn read_limit(&self, page: &LoadedPageRow) -> Result<Option<Limit>, sqlx::Error> {
        let limit: Option<LimitRow> = sqlx::query_as(
            r#"SELECT project."onCallSmsLimit", project."onCallPhoneCallLimit",
                      project."onCallLimitMinutes", project."onCallLimitExemptSeverityIds"
               FROM "Project" AS project
               JOIN "OnCallDutyPolicyExecutionLog" AS run ON run."_id" = $2
               WHERE project."_id" = $1 AND project."limitOnCallSmsAndCalls"
                 AND (run."triggeredByUserId" IS NULL OR run."triggeredByWorkflowId" IS NOT NULL)"#,
        )
        .bind(page.project_id)
        .bind(page.execution_log_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((sms, calls, minutes, chosen)) = limit else {
            return Ok(None);
        };
        let (_, is_of_incidents, Some(severity)) = self.resolve_rule_scope(page).await? else {
            return Ok(None);
        };
        let of = (page.project_id, is_of_incidents, severity);
        let gets_through = always_gets_through(&self.pool, of, chosen.map(|chosen| chosen.0));
        Ok((!gets_through.await?).then_some(Limit {
            sms,
            calls,
            minutes,
        }))
    }
}

/// Whether pages of `severity`, one of a project's incidents or of its alerts, always get through,
/// where the project `chose` these severities of both.
pub(super) async fn always_gets_through(
    pool: &PgPool,
    (project, is_of_incidents, severity): (Uuid, bool, Uuid),
    chose: Option<Vec<Uuid>>,
) -> Result<bool, sqlx::Error> {
    let of_incidents = "IncidentSeverity";
    let of_alerts = "AlertSeverity";
    let (table, other) = match is_of_incidents {
        true => (of_incidents, of_alerts),
        false => (of_alerts, of_incidents),
    };
    if let Some(chosen) = chose {
        if is_choice_left(pool, project, &chosen, (table, other)).await? {
            return Ok(gets_through(severity, Some(&chosen), &[]));
        }
    }
    let ranked: Vec<RankedSeverity> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT "_id", COALESCE("isArchived", FALSE) FROM "{table}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC"#
    )))
    .bind(project)
    .fetch_all(pool)
    .await?;
    Ok(gets_through(severity, None, &ranked))
}

/// Whether a project still means the severities that it `chose`, for a page of a severity in
/// `table`: one of them is there still, or none of those it chose was deleted, so that it wants
/// none of these to get through.
async fn is_choice_left(
    pool: &PgPool,
    project: Uuid,
    chosen: &[Uuid],
    (table, other): (&str, &str),
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT EXISTS (SELECT 1 FROM "{table}"
                          WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL)
               OR NOT EXISTS (
                   SELECT 1 FROM UNNEST($2::uuid[]) AS chosen("id")
                   WHERE NOT EXISTS (SELECT 1 FROM "{other}"
                                     WHERE "projectId" = $1 AND "_id" = chosen."id"
                                       AND "deletedAt" IS NULL))"#
    )))
    .bind(project)
    .bind(chosen)
    .fetch_one(pool)
    .await
}

/// Writes those of the `notifications` of `page` as held that go over `limit`. When that cannot
/// be told none of them is, and `write` can go on.
///
/// # Errors
///
/// The database's, when `write` cannot go on.
pub(super) async fn hold(
    write: &mut PgConnection,
    page: &LoadedPageRow,
    limit: Limit,
    notifications: &[&NotificationToSend],
) -> Result<Held, sqlx::Error> {
    let mut attempt = write.begin().await?;
    match hold_in_turn(&mut attempt, page, limit, notifications).await {
        Ok(held) => {
            attempt.commit().await?;
            Ok(held)
        }
        Err(error) => {
            tracing::warn!(
                user_on_call_log_id = %page.user_on_call_log_id,
                %error,
                "Could not count how many SMS messages and calls a person got; their page goes out"
            );
            attempt.rollback().await?;
            Ok(Held::default())
        }
    }
}

async fn hold_in_turn(
    write: &mut PgConnection,
    page: &LoadedPageRow,
    limit: Limit,
    notifications: &[&NotificationToSend],
) -> Result<Held, sqlx::Error> {
    sqlx::query("SELECT set_config('lock_timeout', $1, TRUE)")
        .bind(WAITS_FOR_ITS_TURN)
        .execute(&mut *write)
        .await?;
    let mut held = Held::default();
    // Always in the same order, so that no two pages wait for each other.
    for channel in LimitedChannel::ALL {
        let of_channel: Vec<&NotificationToSend> = notifications
            .iter()
            .copied()
            .filter(|sent| limited(sent.target.channel) == Some(channel))
            .collect();
        if !of_channel.is_empty() {
            hold_of_channel(write, page, (channel, limit), &of_channel, &mut held).await?;
        }
    }
    if let Some(line) = &held.line {
        // Of a page that starts now, whoever starts it says so.
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline"
               SET "statusMessage" = $2, "version" = "version" + 1, "updatedAt" = NOW()
               WHERE "_id" = $1 AND "status" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(page.execution_log_timeline_id)
        .bind(line)
        .bind(STEP_NOTIFICATION_SENT)
        .execute(&mut *write)
        .await?;
    }
    sqlx::query("SET LOCAL lock_timeout TO DEFAULT")
        .execute(&mut *write)
        .await?;
    Ok(held)
}

async fn hold_of_channel(
    write: &mut PgConnection,
    page: &LoadedPageRow,
    (channel, limit): (LimitedChannel, Limit),
    notifications: &[&NotificationToSend],
    held: &mut Held,
) -> Result<(), sqlx::Error> {
    let name = channel.name();
    // One page of a person at a time, until the transaction ends.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!(
            "on-call-limit:{}:{}:{name}",
            page.project_id, page.user_id
        ))
        .execute(&mut *write)
        .await?;
    if !do_summaries_go_out(write, page, channel).await? {
        return Ok(());
    }
    // One that did not go out may be tried again much later.
    let open: Option<(Uuid, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "id", "due_at" FROM public."ou_page_summaries"
           WHERE "user_id" = $1 AND "project_id" = $2 AND "channel" = $3
             AND "takes_more" AND "begun_at" IS NULL AND "sent_at" IS NULL AND "ended_at" IS NULL
             AND "due_at" <= statement_timestamp() + make_interval(mins => $4)
           ORDER BY "id" LIMIT 1
           FOR UPDATE"#,
    )
    .bind(page.user_id)
    .bind(page.project_id)
    .bind(name)
    .bind(limit.minutes)
    .fetch_optional(&mut *write)
    .await?;
    let (summary, room) = match open {
        // It takes all that come until it goes out.
        Some((id, due)) => (id, Room { now: 0, due }),
        None => {
            let room = read_room(write, page, (channel, limit), notifications.len()).await?;
            if room.now == notifications.len() {
                return Ok(());
            }
            let id = Uuid::now_v7();
            sqlx::query(
                r#"INSERT INTO public."ou_page_summaries"
                       ("id", "project_id", "user_id", "channel", "due_at")
                   VALUES ($1, $2, $3, $4, $5)"#,
            )
            .bind(id)
            .bind(page.project_id)
            .bind(page.user_id)
            .bind(name)
            .bind(room.due)
            .execute(&mut *write)
            .await?;
            (id, room)
        }
    };
    let line = held_line(channel, (limit.most(channel), limit.minutes), room.due);
    for sent in &notifications[room.now..] {
        FirstLine::of_held(sent, &line).write(write, page).await?;
        sqlx::query(
            r#"INSERT INTO public."ou_held_notifications" ("notification_id", "summary_id")
               VALUES ($1, $2)"#,
        )
        .bind(sent.id)
        .bind(summary)
        .execute(&mut *write)
        .await?;
        let log = log_held(write, page, channel, (sent, &line)).await?;
        held.notifications.push(sent.id);
        held.logs.push((channel, log));
    }
    held.line = Some(line);
    Ok(())
}

/// Whether a summary would follow if something of `page` were held: the job that begins them runs,
/// and none of its person's on `channel` was begun a while ago and never came to an end, as when
/// each server that sends it dies.
async fn do_summaries_go_out(
    write: &mut PgConnection,
    page: &LoadedPageRow,
    channel: LimitedChannel,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT NOT EXISTS (
                      SELECT 1 FROM public."ou_page_summaries"
                      WHERE "ended_at" IS NULL AND "begun_at" IS NULL
                        AND "due_at" < statement_timestamp() - make_interval(mins => $4)
                  )
              AND NOT EXISTS (
                      SELECT 1 FROM public."ou_page_summaries"
                      WHERE "user_id" = $1 AND "project_id" = $2 AND "channel" = $3
                        AND "ended_at" IS NULL
                        AND "begun_at" < statement_timestamp() - make_interval(mins => $4)
                  )"#,
    )
    .bind(page.user_id)
    .bind(page.project_id)
    .bind(channel.name())
    .bind(LATE_AFTER_MINUTES)
    .fetch_one(write)
    .await
}

/// What `page` may send now of `channel`, by the messages that the pages of its project sent its
/// person within the limit's minutes. A summary is one of them, whatever it tells of, from when a
/// server begins it. So is a message that has yet to go out, as when its provider is away: all
/// that wait go out together.
async fn read_room(
    write: &mut PgConnection,
    page: &LoadedPageRow,
    (channel, limit): (LimitedChannel, Limit),
    wanted: usize,
) -> Result<Room, sqlx::Error> {
    let method = channel_of(channel).timeline_column();
    let of_person = format!(
        r#"FROM "UserOnCallLogTimeline" AS n
           WHERE n."userId" = $1 AND n."projectId" = $2 AND n."{method}" IS NOT NULL
             AND n."userNotificationEventType" IS DISTINCT FROM 'Test Page'
             AND n."deletedAt" IS NULL
             AND NOT EXISTS (SELECT 1 FROM public."ou_held_notifications" AS held
                             WHERE held."notification_id" = n."_id")"#
    );
    let (now, sent_at): (DateTime<Utc>, Vec<DateTime<Utc>>) =
        sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT statement_timestamp(),
                      ARRAY(
                          SELECT "at" FROM (
                              SELECT statement_timestamp() AS "at" {of_person}
                                AND n."status" = 'Sending'
                                AND n."createdAt" > statement_timestamp() - make_interval(hours => $6)
                              UNION ALL
                              SELECT n."createdAt" {of_person}
                                AND n."status" IN ('Sent', 'Acknowledged', 'Passed On', 'Not Answered')
                                AND n."createdAt" > statement_timestamp() - make_interval(mins => $4)
                              UNION ALL
                              SELECT COALESCE("sent_at", "begun_at") FROM public."ou_page_summaries"
                              WHERE "user_id" = $1 AND "project_id" = $2 AND "channel" = $3
                                AND COALESCE("sent_at", "begun_at")
                                    > statement_timestamp() - make_interval(mins => $4)
                          ) AS "sent"
                          ORDER BY "at" DESC LIMIT $5
                      )"#
        )))
        .bind(page.user_id)
        .bind(page.project_id)
        .bind(channel.name())
        .bind(limit.minutes)
        .bind(i64::from(limit.most(channel)))
        .bind(ON_THEIR_WAY_FOR_HOURS)
        .fetch_one(write)
        .await?;
    Ok(limit.room(channel, &sent_at, wanted, now))
}

/// Writes a held message of `page` in the log of its channel, as one that was not sent.
async fn log_held(
    write: &mut PgConnection,
    page: &LoadedPageRow,
    channel: LimitedChannel,
    (sent, line): (&NotificationToSend, &str),
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    let (cost, content) = match channel {
        LimitedChannel::Sms => ("smsCostInUSDCents", r#""smsText""#),
        LimitedChannel::Call => ("callCostInUSDCents", r#""callData""#),
    };
    // A text that was never written is none. What a call says always has a value.
    let nothing = match channel {
        LimitedChannel::Sms => "NULL",
        LimitedChannel::Call => "'{}'::jsonb",
    };
    let table = channel.log_table();
    sqlx::query(AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" (
               "_id", "createdAt", "updatedAt", "version", "createdByActorType", "{cost}",
               "attempts", {content}, "projectId", "toNumber", "status", "statusMessage",
               "incidentId", "alertId", "userId", "teamId", "onCallDutyPolicyId",
               "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId",
               "userOnCallLogTimelineId"
           )
           VALUES (
               $1, NOW(), NOW(), 1, 'System', 0,
               0, {nothing}, $2, $3, '{HELD}', $4,
               $5, $6, $7, $8, $9, $10, $11, $12
           )"#
    )))
    .bind(id)
    .bind(page.project_id)
    .bind(fit(&sent.target.destination, 30))
    .bind(line)
    .bind(page.incident_id)
    .bind(page.alert_id)
    .bind(page.user_id)
    .bind(page.team_id)
    .bind(page.policy_id)
    .bind(page.escalation_rule_id)
    .bind(page.schedule_id)
    .bind(sent.id)
    .execute(&mut *write)
    .await?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Limit = Limit {
        sms: 3,
        calls: 1,
        minutes: 5,
    };

    fn at(second: i64) -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + Duration::seconds(second)
    }

    fn room(sent_at: &[i64], wanted: usize) -> (usize, i64) {
        let sent_at: Vec<_> = sent_at.iter().map(|second| at(*second)).collect();
        let room = LIMIT.room(LimitedChannel::Sms, &sent_at, wanted, at(1_000));
        (room.now, room.due.timestamp())
    }

    #[test]
    fn a_message_goes_out_while_there_is_room() {
        assert_eq!(room(&[], 1).0, 1);
        assert_eq!(room(&[990, 980], 1).0, 1);
        assert_eq!(room(&[990, 980, 970], 1), (0, 970 + 300));
    }

    /// A summary is due once the person may get a message again, not `minutes` after the last.
    #[test]
    fn the_rest_is_due_once_the_oldest_message_makes_room() {
        // One goes out now: the last three are that one, 990 and 980.
        assert_eq!(room(&[990, 980], 2), (1, 980 + 300));
        assert_eq!(room(&[990], 5), (2, 990 + 300));
        // All three go out now.
        assert_eq!(room(&[], 5), (3, 1_000 + 300));
    }

    #[test]
    fn a_limit_lowered_meanwhile_holds_from_then_on() {
        // Five went out under the limit before: the newest three count.
        assert_eq!(room(&[990, 980, 970, 960, 950], 2), (0, 970 + 300));
    }

    #[test]
    fn the_most_severe_gets_through_where_nobody_chose() {
        let [archived, critical, major, minor] = [1, 2, 3, 4].map(Uuid::from_u128);
        let ranked = [
            (archived, true),
            (critical, false),
            (major, false),
            (minor, false),
        ];
        assert!(gets_through(critical, None, &ranked));
        // It ranks above the most severe that is still in use.
        assert!(gets_through(archived, None, &ranked));
        assert!(!gets_through(major, None, &ranked));
        assert!(!gets_through(minor, None, &ranked));
        // Nobody knows how severe this is.
        assert!(gets_through(Uuid::from_u128(9), None, &ranked));
        assert!(gets_through(major, None, &[(major, true)]));
    }

    #[test]
    fn what_a_project_chose_gets_through_and_nothing_else() {
        let [critical, major] = [2, 3].map(Uuid::from_u128);
        let ranked = [(critical, false), (major, false)];
        assert!(gets_through(major, Some(&[major]), &ranked));
        assert!(!gets_through(critical, Some(&[major]), &ranked));
        assert!(!gets_through(critical, Some(&[]), &ranked));
    }
}
