//! Each on-call page's result is counted for OneUptime Health as it is
//! written (#14998, the Node release's `NotificationDeliveryLedger`): once,
//! by the channel it went by, in the Valkey the counts are kept in - here
//! under keys of this test's own, taken out after.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ou_admin::delivery_ledger::{facts, install, DeliveryChannel, DeliveryFacts, DeliveryLedger};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_workers::user_notifications::record_timeline_send_result_from;
use sqlx::PgPool;
use uuid::Uuid;

use crate::fixtures::TestResult;

/// A notification of an on-call page on its way, by the channel `column`
/// names. The records it names are not there: what is read and written here
/// is its own row.
async fn sending_page(pool: &PgPool, column: &str) -> Result<Uuid, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    let id = sqlx::query_scalar(&format!(
        r#"INSERT INTO "UserOnCallLogTimeline"
             (version, "projectId", "userId", "userNotificationLogId",
              "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
              "userNotificationEventType", status, "statusMessage", "{column}",
              "createdAt", "updatedAt")
           VALUES (1, uuid_generate_v4(), uuid_generate_v4(), uuid_generate_v4(),
                   uuid_generate_v4(), uuid_generate_v4(),
                   'Incident Created', 'Sending', 'Sending', uuid_generate_v4(), now(), now())
           RETURNING _id"#
    ))
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    Ok(id)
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
    assert!(record_timeline_send_result_from(&pool, sms, "Error", "Twilio refused it")
        .await?
        .is_some());
    assert!(record_timeline_send_result_from(&pool, email, "Sent", "Sent")
        .await?
        .is_some());
    // Settled already: written once, counted once.
    assert!(record_timeline_send_result_from(&pool, sms, "Error", "Again")
        .await?
        .is_none());

    // The counts are written without waiting for them: read until they are.
    let mut read = DeliveryFacts::default();
    for _ in 0..50 {
        read = facts(&ledger.read_last_hour(Utc::now()).await?, Utc::now());
        let pages = &read.on_call_pages_last_hour;
        if pages.sent + pages.failed >= 2 {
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
