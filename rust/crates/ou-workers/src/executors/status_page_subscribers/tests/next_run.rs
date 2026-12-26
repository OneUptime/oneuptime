//! What a run could not make, or could not finish, the next run goes on with: a page's report, and
//! the reminder before a maintenance. Nobody is sent either of them twice, and what is given up is
//! said where people look.

use super::deliveries::page_has_its_own_mail_server;
use super::next_reports::every;
use super::subscribed::{Subscribed, TestResult};
use super::*;
use crate::cron::HandlerError;
use crate::test_helpers::{mail_service_over, CapturedEmails};
use async_trait::async_trait;
use chrono::SubsecRound;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailTransports};
use ou_notifications::email_settings::SendGridConfig;
use std::time::Duration;

/// A mail service with whose first email the time of a run is over.
#[derive(Debug, Clone)]
struct LastEmail {
    taken: CapturedEmails,
    time: JobDeadline,
}

#[async_trait]
impl MailTransport for LastEmail {
    fn provider_name(&self) -> &'static str {
        "last-email"
    }

    async fn send_mail(&self, email: &EmailMessage) -> Result<Option<String>, EmailError> {
        let email = (email.to.clone(), email.subject.clone(), email.html.clone());
        self.taken.lock().await.push(email);
        let reason = "the time is over".to_owned();
        self.time.end(DeadlineReason::Timeout(reason));
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for LastEmail {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

/// The time of a run that is over with the first email the shop sends.
fn over_with_the_first_email(shop: &mut Subscribed) -> JobDeadline {
    let time = JobDeadline::none();
    let transports = LastEmail {
        taken: Arc::clone(&shop.emails),
        time: time.clone(),
    };
    shop.deps.mail_service = Some(mail_service_over(&shop.pool, Arc::new(transports)));
    time
}

/// `table` cannot be read until [`back`].
async fn away(shop: &Subscribed, table: &str) -> TestResult {
    let sql = format!(r#"ALTER TABLE "{table}" RENAME TO "away""#);
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&shop.pool)
        .await?;
    Ok(())
}

async fn back(shop: &Subscribed, table: &str) -> TestResult {
    let sql = format!(r#"ALTER TABLE "away" RENAME TO "{table}""#);
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&shop.pool)
        .await?;
    Ok(())
}

/// Whom the shop sent an email since the last time.
async fn addresses(shop: &Subscribed) -> Vec<String> {
    let emailed = shop.emailed().await.into_iter();
    emailed.map(|(address, _)| address).collect()
}

/// The page's monthly report is due since a minute ago.
async fn report_is_due(shop: &Subscribed) -> TestResult<DateTime<Utc>> {
    let due = (Utc::now() - ChronoDuration::minutes(1)).trunc_subsecs(3);
    sqlx::query(
        r#"UPDATE "StatusPage" SET "isReportEnabled" = TRUE, "sendNextReportBy" = $2,
               "reportRecurringInterval" = $3, "reportTimezone" = 'UTC'
           WHERE "_id" = $1"#,
    )
    .bind(shop.page)
    .bind(due)
    .bind(every("Month", 1))
    .execute(&shop.pool)
    .await?;
    Ok(due)
}

async fn send_reports(shop: &Subscribed) -> Result<u64, HandlerError> {
    send_status_page_reports(&shop.deps, &JobDeadline::none()).await
}

/// What the page's card says of a report: when it was due, what kept it from its subscribers, and
/// whether it was given up.
async fn on_the_card(shop: &Subscribed) -> TestResult<Option<(DateTime<Utc>, String, bool)>> {
    let said = undelivered_report(&shop.pool, shop.page).await?;
    Ok(said.map(|report| (report.due_at, report.problem, report.is_given_up)))
}

#[tokio::test]
async fn a_report_whose_figures_cannot_be_read_goes_out_once_they_can() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let due = report_is_due(&shop).await?;
    away(&shop, "StatusPageDownMonitorStatus").await?;
    for run in 1..=2 {
        assert!(send_reports(&shop).await.is_err(), "run {run}");
        assert!(addresses(&shop).await.is_empty(), "run {run}");
        let problem = "The report's figures could not be read.".to_owned();
        assert_eq!(on_the_card(&shop).await?, Some((due, problem, false)));
    }

    back(&shop, "StatusPageDownMonitorStatus").await?;
    assert_eq!(send_reports(&shop).await?, 1);
    let report = (
        "reader@example.com".to_owned(),
        "[Report] Shop status".to_owned(),
    );
    assert_eq!(shop.emailed().await, [report]);
    assert_eq!(on_the_card(&shop).await?, None);
    assert_eq!(send_reports(&shop).await?, 0);
    assert!(addresses(&shop).await.is_empty());
    Ok(())
}

/// The first of the page's 1,001 subscribers and the last one have an email address: one is read
/// with the first thousand, the other after them.
#[tokio::test]
async fn a_report_that_ended_after_the_first_thousand_goes_to_the_others_alone() -> TestResult {
    let Some(mut shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let due = report_is_due(&shop).await?;
    sqlx::query(r#"DELETE FROM "StatusPageSubscriber""#)
        .execute(&shop.pool)
        .await?;
    for (id, address) in [
        ("00000000-0000-4000-8000-000000000001", "first@example.com"),
        ("ffffffff-ffff-4fff-bfff-ffffffffffff", "last@example.com"),
    ] {
        let subscriber = json!({ "_id": id, "subscriberEmail": address });
        shop.subscriber(subscriber, true).await?;
    }
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber"
               ("_id", "version", "projectId", "statusPageId", "subscriberPhone",
                "isSubscriptionConfirmed", "unsubscribeToken")
           SELECT gen_random_uuid(), 1, $1, $2, '+1555' || (1000000 + number), TRUE,
                  md5(number::text) || md5(number::text)
           FROM generate_series(1, 999) AS number"#,
    )
    .bind(shop.project)
    .bind(shop.page)
    .execute(&shop.pool)
    .await?;

    let time = over_with_the_first_email(&mut shop);
    assert_eq!(send_status_page_reports(&shop.deps, &time).await?, 0);
    assert_eq!(addresses(&shop).await, ["first@example.com"]);
    let problem = "Sending the report ended before its last subscriber.".to_owned();
    assert_eq!(on_the_card(&shop).await?, Some((due, problem, false)));

    assert_eq!(send_reports(&shop).await?, 1);
    assert_eq!(addresses(&shop).await, ["last@example.com"]);
    assert_eq!(on_the_card(&shop).await?, None);
    assert_eq!(send_reports(&shop).await?, 0);
    assert!(addresses(&shop).await.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_card_says_why_a_report_was_given_up_until_the_one_after_the_next() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let server = page_has_its_own_mail_server(&shop, "").await?;
    let due = report_is_due(&shop).await?;
    let problem = "The status page's own mail server cannot be used: Project SMTP config from \
                   email is not set.";
    assert_eq!(send_reports(&shop).await?, 0);
    assert!(addresses(&shop).await.is_empty());
    let said = on_the_card(&shop).await?;
    assert_eq!(said, Some((due, problem.to_owned(), false)));

    // The next report is due, and the mail server has a sender now.
    sqlx::query(
        r#"UPDATE "ProjectSMTPConfig" SET "fromEmail" = 'status@example.com' WHERE "_id" = $1"#,
    )
    .bind(server)
    .execute(&shop.pool)
    .await?;
    report_is_due(&shop).await?;
    assert_eq!(send_reports(&shop).await?, 1);
    assert_eq!(addresses(&shop).await, ["reader@example.com"]);
    let said = on_the_card(&shop).await?;
    assert_eq!(said, Some((due, problem.to_owned(), true)));

    report_is_due(&shop).await?;
    assert_eq!(send_reports(&shop).await?, 1);
    assert_eq!(addresses(&shop).await, ["reader@example.com"]);
    assert_eq!(on_the_card(&shop).await?, None);
    Ok(())
}

/// A page that sends no reports any more, and one that is gone, are sent none that was begun.
#[tokio::test]
async fn a_begun_report_of_a_page_that_sends_none_any_more_is_over() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    for no_more in [
        r#"UPDATE "StatusPage" SET "isReportEnabled" = FALSE"#,
        r#"UPDATE "StatusPage" SET "deletedAt" = NOW()"#,
    ] {
        report_is_due(&shop).await?;
        away(&shop, "StatusPageDownMonitorStatus").await?;
        assert!(send_reports(&shop).await.is_err());
        back(&shop, "StatusPageDownMonitorStatus").await?;
        sqlx::query(no_more).execute(&shop.pool).await?;
        assert_eq!(send_reports(&shop).await?, 1, "{no_more}");
        assert_eq!(send_reports(&shop).await?, 0, "{no_more}");
        assert!(addresses(&shop).await.is_empty(), "{no_more}");
        assert_eq!(on_the_card(&shop).await?, None, "{no_more}");
    }
    Ok(())
}

/// A maintenance event that starts in an hour, and whose reminder is due since a minute ago.
async fn reminder_is_due(shop: &Subscribed) -> TestResult<Uuid> {
    let due = json!({
        "nextSubscriberNotificationBeforeTheEventAt": Utc::now() - ChronoDuration::minutes(1),
        "sendSubscriberNotificationsOnBeforeTheEvent": [every("Hour", 1)],
    });
    shop.maintenance(due).await
}

async fn remind(shop: &Subscribed) -> Result<u64, HandlerError> {
    send_scheduled_maintenance_subscriber_reminders(&shop.deps, &JobDeadline::none()).await
}

/// The one new entry of the maintenance's feed: its first words, and what stands beside it.
async fn entry(shop: &Subscribed) -> TestResult<(String, String)> {
    let (said, more, _) = shop.only_entry("ScheduledMaintenanceFeed").await?;
    let words = said.split_once('[').ok_or("no link")?.0;
    let words = words.trim_start_matches("🗓️ ").trim_end();
    Ok((words.to_owned(), more))
}

const SENT: &str = "**Reminder Notification Sent to Subscribers for";
const NOT_TO_EVERYONE: &str = "**Not every subscriber was sent the reminder** for";
const NOT_SENT: &str = "**No Reminder Notification Sent to Subscribers for";

#[tokio::test]
async fn a_reminder_that_cannot_be_read_goes_out_once_it_can() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    reminder_is_due(&shop).await?;
    away(&shop, "ScheduledMaintenanceMonitor").await?;
    for run in 1..=2 {
        assert!(remind(&shop).await.is_err(), "run {run}");
        assert!(addresses(&shop).await.is_empty(), "run {run}");
        assert!(shop.webhooks().await.is_empty(), "run {run}");
        assert!(shop.feed("ScheduledMaintenanceFeed").await?.is_empty());
    }

    back(&shop, "ScheduledMaintenanceMonitor").await?;
    assert_eq!(remind(&shop).await?, 1);
    assert_eq!(addresses(&shop).await, ["reader@example.com"]);
    assert_eq!(shop.webhooks().await.len(), 1);
    let (said, more) = entry(&shop).await?;
    assert_eq!(said, SENT);
    assert!(more.contains("1 email, 1 webhook sent."), "{more}");
    assert_eq!(remind(&shop).await?, 0);
    assert!(addresses(&shop).await.is_empty());
    assert!(shop.feed("ScheduledMaintenanceFeed").await?.is_empty());
    Ok(())
}

/// The shop writes to one subscriber after the other, the one with the email address first.
async fn one_after_the_other(shop: &mut Subscribed) -> TestResult {
    let mut env = EnvSource::clone(&shop.deps.env);
    env.set("SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY", "1");
    shop.deps.env = Arc::new(env);
    sqlx::query(
        r#"UPDATE "StatusPageSubscriber" SET "_id" = '00000000-0000-4000-8000-000000000001'
           WHERE "subscriberEmail" IS NOT NULL"#,
    )
    .execute(&shop.pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_reminder_that_ended_halfway_goes_to_the_others_alone() -> TestResult {
    let Some(mut shop) = Subscribed::new().await? else {
        return Ok(());
    };
    one_after_the_other(&mut shop).await?;
    reminder_is_due(&shop).await?;
    let time = over_with_the_first_email(&mut shop);
    let reminders = send_scheduled_maintenance_subscriber_reminders(&shop.deps, &time);
    assert_eq!(reminders.await?, 0);
    assert_eq!(addresses(&shop).await, ["reader@example.com"]);
    assert!(shop.webhooks().await.is_empty());
    let (said, more) = entry(&shop).await?;
    assert_eq!(said, NOT_TO_EVERYONE);
    assert!(
        more.contains("1 email sent. The send ran out of time"),
        "{more}"
    );
    let goes_on = "OneUptime goes on with the others in the next minute, until the maintenance \
                   starts.";
    assert!(more.ends_with(goes_on), "{more}");

    assert_eq!(remind(&shop).await?, 1);
    assert!(addresses(&shop).await.is_empty());
    assert_eq!(shop.webhooks().await.len(), 1);
    let (said, more) = entry(&shop).await?;
    assert_eq!(said, SENT);
    let told = "1 webhook sent. Not sent again to 1 subscriber who was sent it before.";
    assert!(more.contains(told), "{more}");
    assert_eq!(remind(&shop).await?, 0);
    assert!(shop.webhooks().await.is_empty());
    Ok(())
}

/// A reminder is given up when the maintenance starts, by its time or by its state, and when its
/// next one is due. The feed of the event says so.
#[tokio::test]
async fn the_feed_says_that_a_reminder_was_given_up_and_why() -> TestResult {
    let Some(mut shop) = Subscribed::new().await? else {
        return Ok(());
    };
    // Nobody was reminded before it started.
    let event = reminder_is_due(&shop).await?;
    away(&shop, "ScheduledMaintenanceMonitor").await?;
    assert!(remind(&shop).await.is_err());
    let started = r#"UPDATE "ScheduledMaintenance"
        SET "startsAt" = NOW() - INTERVAL '1 minute' WHERE "_id" = $1"#;
    sqlx::query(started).bind(event).execute(&shop.pool).await?;
    assert_eq!(remind(&shop).await?, 1);
    let why = "This scheduled maintenance started before its subscribers could be reminded.";
    assert_eq!(entry(&shop).await?, (NOT_SENT.to_owned(), why.to_owned()));

    // The next reminder of another one was due first, and goes out.
    back(&shop, "ScheduledMaintenanceMonitor").await?;
    let event = reminder_is_due(&shop).await?;
    away(&shop, "ScheduledMaintenanceMonitor").await?;
    assert!(remind(&shop).await.is_err());
    let next_is_due = r#"UPDATE "ScheduledMaintenance"
        SET "nextSubscriberNotificationBeforeTheEventAt" = NOW() - INTERVAL '1 second'
        WHERE "_id" = $1"#;
    sqlx::query(next_is_due)
        .bind(event)
        .execute(&shop.pool)
        .await?;
    assert!(remind(&shop).await.is_err());
    let why = "The next reminder was due before this one could be sent.";
    assert_eq!(entry(&shop).await?, (NOT_SENT.to_owned(), why.to_owned()));
    back(&shop, "ScheduledMaintenanceMonitor").await?;
    assert_eq!(remind(&shop).await?, 1);
    assert_eq!(addresses(&shop).await, ["reader@example.com"]);
    assert_eq!(shop.webhooks().await.len(), 1);
    assert_eq!(entry(&shop).await?.0, SENT);

    // Some of its subscribers were reminded before somebody started it early.
    one_after_the_other(&mut shop).await?;
    let event = reminder_is_due(&shop).await?;
    let time = over_with_the_first_email(&mut shop);
    let reminders = send_scheduled_maintenance_subscriber_reminders(&shop.deps, &time);
    assert_eq!(reminders.await?, 0);
    assert_eq!(addresses(&shop).await, ["reader@example.com"]);
    assert_eq!(entry(&shop).await?.0, NOT_TO_EVERYONE);
    let ongoing =
        json!({ "name": "Ongoing", "color": "#f59e0b", "order": 2, "isOngoingState": true });
    let ongoing = shop.row("ScheduledMaintenanceState", ongoing).await?;
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance" SET "currentScheduledMaintenanceStateId" = $2
           WHERE "_id" = $1"#,
    )
    .bind(event)
    .bind(ongoing)
    .execute(&shop.pool)
    .await?;
    assert_eq!(remind(&shop).await?, 1);
    assert!(shop.webhooks().await.is_empty());
    let why = "This scheduled maintenance started before its other subscribers could be reminded.";
    let given_up = (NOT_TO_EVERYONE.to_owned(), why.to_owned());
    assert_eq!(entry(&shop).await?, given_up);
    assert_eq!(remind(&shop).await?, 0);
    Ok(())
}
