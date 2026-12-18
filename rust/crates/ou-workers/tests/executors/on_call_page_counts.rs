//! Each on-call page's result is counted for OneUptime Health as it is
//! written (#14998, the Node release's `NotificationDeliveryLedger`): once,
//! by the channel it went by, in the Valkey the counts are kept in - here
//! under keys of this test's own, taken out after.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ou_admin::delivery_ledger::{facts, install, DeliveryChannel, DeliveryFacts, DeliveryLedger};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::user_notifications::{
    record_timeline_send_result_from, ChannelDispatcher, NotificationAbout,
};
use serde_json::Map;
use sqlx::PgPool;
use uuid::Uuid;

use crate::fixtures::{mail_to, server_email, Mailbox, TestResult};

/// A notification of an on-call page on its way, by the channel `column`
/// names. The records it names are not there: what is read and written here
/// is its own row.
async fn sending_page(pool: &PgPool, column: &str) -> Result<Uuid, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    // The column is one of the channels' own, named by the test.
    let id = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserOnCallLogTimeline"
             (version, "projectId", "userId", "userNotificationLogId",
              "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
              "userNotificationEventType", status, "statusMessage", "{column}",
              "createdAt", "updatedAt")
           VALUES (1, uuid_generate_v4(), uuid_generate_v4(), uuid_generate_v4(),
                   uuid_generate_v4(), uuid_generate_v4(),
                   'Incident Created', 'Sending', 'Sending', uuid_generate_v4(), now(), now())
           RETURNING _id"#
    )))
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    Ok(id)
}

/// The counts of the last hour under `prefix`, read until `done` says they
/// are all written (they are written without waiting for them), then taken
/// out of the Valkey the tests share.
async fn counted(
    valkey: &ValkeyCacheBackend,
    ledger: &DeliveryLedger,
    prefix: &str,
    done: impl Fn(&DeliveryFacts) -> bool,
) -> Result<DeliveryFacts, Box<dyn std::error::Error>> {
    let mut read = DeliveryFacts::default();
    for _ in 0..50 {
        read = facts(&ledger.read_last_hour(Utc::now()).await?, Utc::now());
        if done(&read) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let hour_ms = Utc::now().timestamp_millis().div_euclid(3_600_000) * 3_600_000;
    for hour in [hour_ms - 3_600_000, hour_ms] {
        valkey
            .delete(&format!("{prefix}notification-delivery-minutes:{hour}"))
            .await?;
        valkey
            .delete(&format!("{prefix}notification-delivery-hours:{hour}"))
            .await?;
    }
    Ok(read)
}

fn page_email() -> EmailEnvelope {
    EmailEnvelope {
        subject: "You are paged".to_string(),
        is_subject_literal: true,
        template_type: None,
        vars: Map::new(),
        body: Some("An incident was created.".to_string()),
        language: None,
    }
}

/// A page deliberately not sent - here, for a project that is not there, as
/// for one blocked, with the channel off or too little balance - is counted
/// as not sent, never as failed: it is no failure of the server's (the Node
/// release's `markNotSent`). An email page is counted where the mail
/// service's answer is known, once, as the mail service writes the page's
/// notification itself.
#[tokio::test]
async fn a_page_not_sent_is_no_failure_and_an_email_page_is_counted_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-workers-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    install(ledger.clone());
    let mailbox = Arc::new(Mailbox::default());
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        Some(mail_to(&pool, &mailbox)),
        &EnvSource::from_pairs([("HOST", "oneuptime.example.com")]),
        false,
        "https://oneuptime.example.com",
    );
    // A project that is not there: the SMS is refused before it is sent.
    let about = |timeline: Uuid| NotificationAbout {
        project_id: Some(Uuid::new_v4()),
        user_on_call_log_timeline_id: Some(timeline),
        ..NotificationAbout::default()
    };
    // No project: an email keeps no project's log, only the page's notification.
    let about_email = |timeline: Uuid| NotificationAbout {
        user_on_call_log_timeline_id: Some(timeline),
        ..NotificationAbout::default()
    };

    let sms = sending_page(&pool, "userSmsId").await?;
    let out = dispatcher
        .send_sms("+14155550123", "You are paged", &about(sms))
        .await;
    assert!(!out.sent, "{out:?}");
    assert_eq!(out.status_message, "Project not found.");

    // No email set up on the server: the email fails, and its notification
    // says so already when the dispatcher's own write comes.
    let failed_email = sending_page(&pool, "userEmailId").await?;
    let out = dispatcher
        .send_email(
            "oncall@example.com",
            page_email(),
            &about_email(failed_email),
            None,
        )
        .await;
    assert!(!out.sent, "{out:?}");
    server_email(&pool).await?;
    let sent_email = sending_page(&pool, "userEmailId").await?;
    let out = dispatcher
        .send_email(
            "oncall@example.com",
            page_email(),
            &about_email(sent_email),
            None,
        )
        .await;
    assert!(out.sent, "{out:?}");
    assert_eq!(mailbox.sent.lock().len(), 1);
    // What the page's run writes after, once its notification is settled,
    // counts nothing again.
    for email in [failed_email, sent_email] {
        assert!(
            record_timeline_send_result_from(&pool, email, "Sent", "Sent")
                .await?
                .is_none()
        );
    }
    let statuses: Vec<String> = sqlx::query_scalar(
        r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = ANY($1) ORDER BY "createdAt""#,
    )
    .bind(vec![sms, failed_email, sent_email])
    .fetch_all(&pool)
    .await?;
    assert_eq!(statuses, ["Error", "Error", "Sent"]);

    let read = counted(&valkey, &ledger, &prefix, |read| {
        let pages = &read.on_call_pages_last_hour;
        pages.sent + pages.failed + pages.not_sent >= 3
    })
    .await?;
    let pages = &read.on_call_pages_last_hour;
    assert_eq!(
        (pages.sent, pages.failed, pages.not_sent),
        (1, 1, 1),
        "{read:?}"
    );
    assert_eq!(
        read.on_call_failures_last_hour
            .iter()
            .map(|failure| (failure.channel, failure.count))
            .collect::<Vec<_>>(),
        vec![(DeliveryChannel::Email, 1)]
    );
    Ok(())
}

#[tokio::test]
async fn each_on_call_page_result_is_counted_once_by_its_channel() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-workers-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    install(ledger.clone());

    let sms = sending_page(&pool, "userSmsId").await?;
    let email = sending_page(&pool, "userEmailId").await?;
    assert!(
        record_timeline_send_result_from(&pool, sms, "Error", "Twilio refused it")
            .await?
            .is_some()
    );
    assert!(
        record_timeline_send_result_from(&pool, email, "Sent", "Sent")
            .await?
            .is_some()
    );
    // Settled already: written once, counted once.
    assert!(
        record_timeline_send_result_from(&pool, sms, "Error", "Again")
            .await?
            .is_none()
    );

    let read = counted(&valkey, &ledger, &prefix, |read| {
        let pages = &read.on_call_pages_last_hour;
        pages.sent + pages.failed >= 2
    })
    .await?;
    assert_eq!(read.on_call_pages_last_hour.sent, 1, "{read:?}");
    assert_eq!(read.on_call_pages_last_hour.failed, 1, "{read:?}");
    assert_eq!(
        read.on_call_failures_last_hour
            .iter()
            .map(|failure| (failure.channel, failure.count))
            .collect::<Vec<_>>(),
        vec![(DeliveryChannel::Sms, 1)]
    );
    Ok(())
}
