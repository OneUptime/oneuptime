//! What a provider reports of the one message that went out in place of the pages that were held
//! for a person (#14381): each page that it told of says so, wherever somebody looks for it, but
//! for one that was answered meanwhile. The app's routes take the report, against a real
//! PostgreSQL.

use axum::http::StatusCode;
use ou_notifications::held_messages::{held_line, HeldBecame, LimitedChannel, SENT_IN_SUMMARY};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::provider_reports_pg::{Installation, Paged, SECRET, TOKEN};
use crate::provider_webhooks::Webhook;
use crate::router_support::BoxError;

type TestResult = Result<(), BoxError>;

/// Has `message` be the summary of the page it is logged with and of two more, whose
/// notifications these are.
async fn sums_up(
    pool: &PgPool,
    message: Paged,
    channel: LimitedChannel,
    line: &str,
) -> Result<[Uuid; 3], sqlx::Error> {
    let summary = Uuid::new_v4();
    let told = [message.page, Uuid::new_v4(), Uuid::new_v4()];
    sqlx::query(
        r#"INSERT INTO "ou_page_summaries"
               ("id", "project_id", "user_id", "channel", "due_at", "sent_at", "ended_at")
           SELECT $2, "projectId", "userId", $3, NOW(), NOW(), NOW()
           FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
    )
    .bind(message.page)
    .bind(summary)
    .bind(channel.name())
    .execute(pool)
    .await?;
    for id in told {
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId", "userId",
                   "userNotificationLogId", "onCallDutyPolicyExecutionLogId",
                   "onCallDutyPolicyExecutionLogTimelineId", "userNotificationEventType",
                   "status", "statusMessage")
               SELECT $2, 1, "projectId", "userId", "userNotificationLogId",
                      "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                      "userNotificationEventType", $3, $4
               FROM "UserOnCallLogTimeline" WHERE "_id" = $1
               ON CONFLICT ("_id") DO UPDATE SET "status" = $3, "statusMessage" = $4"#,
        )
        .bind(message.page)
        .bind(id)
        .bind(SENT_IN_SUMMARY)
        .bind(line)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ou_held_notifications" ("notification_id", "summary_id", "sent_with")
               VALUES ($1, $2, $3)"#,
        )
        .bind(id)
        .bind(summary)
        .bind(message.page)
        .execute(pool)
        .await?;
        // As it was logged when it was held.
        let (content, nothing) = match channel {
            LimitedChannel::Sms => ("smsText", "NULL"),
            LimitedChannel::Call => ("callData", "'{}'::jsonb"),
        };
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "{}" ("_id", "version", "projectId", "toNumber", "{content}", "status",
                   "statusMessage", "userOnCallLogTimelineId")
               SELECT gen_random_uuid(), 1, "projectId", '+14155550100', {nothing}, $2, $3, "_id"
               FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
            channel.log_table()
        )))
        .bind(id)
        .bind(SENT_IN_SUMMARY)
        .bind(line)
        .execute(pool)
        .await?;
    }
    Ok(told)
}

/// What a notification says, and its line in the log of its channel, each with its status.
type Said = (String, String, String, String);

async fn said_of(
    pool: &PgPool,
    channel: LimitedChannel,
    message: Paged,
    notification: Uuid,
) -> Result<Said, sqlx::Error> {
    sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT n."status", n."statusMessage", log."status", log."statusMessage"
           FROM "UserOnCallLogTimeline" AS n
           JOIN "{}" AS log ON log."userOnCallLogTimelineId" = n."_id" AND log."_id" <> $2
           WHERE n."_id" = $1"#,
        channel.log_table()
    )))
    .bind(notification)
    .bind(message.id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn what_is_reported_of_a_summary_is_said_of_each_page_it_told_of() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::new().await?);
    let pool = &installation.pool;
    for (channel, path, report, of_message) in [
        (
            LimitedChannel::Sms,
            "sms",
            [("MessageStatus", "undelivered"), ("ErrorCode", "30003")],
            "Undelivered",
        ),
        (
            LimitedChannel::Call,
            "call",
            [("CallStatus", "no-answer"), ("ErrorCode", "")],
            "Missed Call",
        ),
    ] {
        let is_call = channel == LimitedChannel::Call;
        let message = installation.paged_through("Twilio", is_call).await?;
        let at = chrono::Utc::now();
        let line =
            HeldBecame::SentInSummary { at, pages: 3 }.line(&held_line(channel, (10, 5), at));
        let [first, second, answered] = sums_up(pool, message, channel, &line).await?;
        installation
            .run(&format!(
                r#"UPDATE "UserOnCallLogTimeline" SET "status" = 'Acknowledged', "isAcknowledged" = true
                   WHERE "_id" = '{answered}'"#
            ))
            .await?;

        let path = format!("/{path}/status-callback/{}/{TOKEN}", message.id);
        let report = Webhook::by("Twilio", SECRET, &path, &report)?;
        for is_first in [true, false] {
            if !is_first {
                // The server stopped before it had written the first report in the log.
                sqlx::query(AssertSqlSafe(format!(
                    r#"UPDATE "{}" SET "status" = $1, "statusMessage" = $2
                       WHERE "userOnCallLogTimelineId" = ANY($3) AND "_id" <> $4"#,
                    channel.log_table()
                )))
                .bind(SENT_IN_SUMMARY)
                .bind(&line)
                .bind([first, second])
                .bind(message.id)
                .execute(pool)
                .await?;
            }
            assert_eq!(installation.answers(&report).await?, StatusCode::OK);
            let reason = line.split_once(" min). ").map(|(reason, _)| reason);
            let reason = format!("{} min). ", reason.unwrap_or_default());
            for page in [first, second] {
                let (status, says, log_status, log_says) =
                    said_of(pool, channel, message, page).await?;
                let (starts, is, is_logged_as) = if is_call {
                    (
                        "It went out in one summary. ",
                        "Not Answered",
                        SENT_IN_SUMMARY,
                    )
                } else {
                    ("Its summary was not delivered. ", "Error", "Error")
                };
                assert!(says.starts_with(&format!("{reason}{starts}")), "{says}");
                assert!(says.len() > reason.len() + starts.len(), "{says}");
                assert_eq!((status.as_str(), log_status.as_str()), (is, is_logged_as));
                assert_eq!(says, log_says);
            }
            let (status, says, ..) = said_of(pool, channel, message, answered).await?;
            assert_eq!((status.as_str(), &says), ("Acknowledged", &line));
        }
        let own: String = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "status" FROM "{}" WHERE "_id" = $1"#,
            channel.log_table()
        )))
        .bind(message.id)
        .fetch_one(pool)
        .await?;
        assert_eq!(own, of_message);
    }
    Ok(())
}
