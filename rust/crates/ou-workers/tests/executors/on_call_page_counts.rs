//! Each notification is counted for OneUptime Health > Delivery by the sender
//! that sends it (#14868, the Node release's `NotificationDeliveryMetrics`):
//! once, by the channel it went by, whose settings sent it and why it failed,
//! in the Valkey the counts are kept in - here under keys of this test's own,
//! taken out after.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::Utc;
use ou_admin::delivery_ledger::{
    facts, install, DeliveryChannel, DeliveryFacts, DeliveryLedger, LedgerRead,
};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_delivery_ledger::CustomChannelIdentity;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::custom_channel::CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::{ExpoPlatform, ExpoPushTarget, PushDeliveryLevel};
use ou_runtime::app_metrics::notification::{
    CHANNEL, CUSTOM_CHANNEL_ID, CUSTOM_CHANNEL_NAME, ON_CALL_PAGE, OUTCOME, PROVIDER,
    PROVIDER_CONFIG, SEND_COUNT, SEND_DURATION,
};
use ou_workers::user_notifications::{
    record_timeline_send_result_from, ChannelDispatcher, NotificationAbout,
};
use parking_lot::Mutex;
use serde_json::{json, Map};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::fixtures::{mail_to, server_email, EveryFeature, Mailbox, TestResult};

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
/// for one blocked, with the channel off or too little balance, and a push
/// while push is turned off for the whole server - is counted as not sent,
/// never as failed: it is no failure of the server's (the Node release's
/// `markNotSent`). An email page is counted where the mail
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
    sqlx::query(r#"UPDATE "GlobalConfig" SET "disablePushNotifications" = TRUE"#)
        .execute(&pool)
        .await?;
    let push = sending_page(&pool, "userPushId").await?;
    let phone = ExpoPushTarget {
        to: "ExponentPushToken[phone]".to_string(),
        title: "You are paged".to_string(),
        body: "An incident was created.".to_string(),
        url: None,
        level: PushDeliveryLevel::Standard,
        sound_name: None,
        volume: None,
        platform: ExpoPlatform::Ios,
        category_id: None,
        data: BTreeMap::new(),
    };
    let out = dispatcher
        .send_push(phone, Some("ios"), Some("Phone"), &about_email(push))
        .await;
    assert!(!out.sent, "{out:?}");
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
    .bind(vec![sms, failed_email, sent_email, push])
    .fetch_all(&pool)
    .await?;
    assert_eq!(statuses, ["Error", "Error", "Sent", "Error"]);

    let read = counted(&valkey, &ledger, &prefix, |read| {
        let pages = &read.on_call_pages_last_hour;
        pages.sent + pages.failed + pages.not_sent >= 4
    })
    .await?;
    let pages = &read.on_call_pages_last_hour;
    assert_eq!(
        (pages.sent, pages.failed, pages.not_sent),
        (1, 1, 2),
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

/// A server of the test's own that answers every request with `status` and `body`, saying
/// how many it was sent.
async fn answering_server(
    status: StatusCode,
    body: &'static str,
) -> Result<(String, Arc<AtomicUsize>), std::io::Error> {
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&asked);
    let app = Router::new().fallback(move || {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            (status, body)
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{address}"), asked))
}

/// Each sender counts what it sends, as the Node release's senders did: an SMS Twilio refused
/// is a failure with Twilio's code, which the Delivery page explains; a person's webhook is
/// counted on its own endpoint. What the page's run writes after, once the notification is
/// settled, counts nothing again.
#[tokio::test]
async fn each_sender_counts_what_it_sends_with_why_it_failed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-workers-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    install(ledger.clone());
    let (twilio, twilio_asked) = answering_server(
        StatusCode::BAD_REQUEST,
        r#"{"code":21211,"message":"The 'To' number is not a valid phone number.","status":400}"#,
    )
    .await?;
    let (webhook, webhook_asked) = answering_server(StatusCode::OK, "{}").await?;
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::from_pairs([
            ("HOST", "oneuptime.example.com"),
            ("GLOBAL_TWILIO_ACCOUNT_SID", "ACserver"),
            ("GLOBAL_TWILIO_AUTH_TOKEN", "server-token"),
            ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15559998888"),
        ]),
        false,
        "https://oneuptime.example.com",
    )
    .with_twilio_base_url(twilio)
    .with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });

    let sms = sending_page(&pool, "userSmsId").await?;
    let out = dispatcher
        .send_sms(
            "+14155550123",
            "You are paged",
            &NotificationAbout {
                user_on_call_log_timeline_id: Some(sms),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!out.sent, "{out:?}");
    assert_eq!(twilio_asked.load(Ordering::SeqCst), 1);
    // Settled already: written once, counted once.
    assert!(
        record_timeline_send_result_from(&pool, sms, "Error", "Again")
            .await?
            .is_none()
    );
    let out = dispatcher
        .send_webhook(
            &format!("{webhook}/hook"),
            None,
            Some("on-call.page"),
            &serde_json::json!({ "title": "You are paged" }),
            &NotificationAbout::default(),
        )
        .await;
    assert!(out.sent, "{out:?}");
    assert_eq!(webhook_asked.load(Ordering::SeqCst), 1);

    let mut read = LedgerRead::default();
    for _ in 0..50 {
        read = ledger.read(Utc::now()).await?;
        if read.hours.iter().map(|count| count.count).sum::<u64>() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let hour_ms = Utc::now().timestamp_millis().div_euclid(3_600_000) * 3_600_000;
    for hour in [hour_ms - 3_600_000, hour_ms] {
        valkey.delete(&ledger.minutes_key(hour)).await?;
        valkey.delete(&ledger.hours_key(hour)).await?;
    }
    let fields: Vec<(String, u64)> = read
        .hours
        .iter()
        .map(|count| (count.key.to_field(), count.count))
        .collect();
    assert_eq!(
        fields,
        vec![
            ("sms|server|1|failed|twilio:21211".to_string(), 1),
            ("webhook|project|0|sent|".to_string(), 1),
        ]
    );
    // And in OneUptime's own metrics, by the provider each was handed to, with how long it
    // took (`notification.send.count`, `.duration`).
    let sms_failed = sent_as("sms", "twilio", "global", "true", "failure");
    assert_eq!(SEND_COUNT.sum_of(&sms_failed), 1.0);
    assert_eq!(SEND_DURATION.count_of(&sms_failed), 1);
    let webhook_sent = sent_as("webhook", "webhook", "project", "false", "success");
    assert_eq!(SEND_COUNT.sum_of(&webhook_sent), 1.0);
    assert_eq!(SEND_DURATION.count_of(&webhook_sent), 1);
    Ok(())
}

/// The attributes `notification.send.count` records a message of `channel` with.
fn sent_as<'a>(
    channel: &'a str,
    provider: &'a str,
    config: &'a str,
    on_call_page: &'a str,
    outcome: &'a str,
) -> [(&'static str, &'a str); 5] {
    [
        ("notification.channel", channel),
        ("notification.provider", provider),
        ("notification.provider.config", config),
        ("notification.on_call_page", on_call_page),
        ("outcome", outcome),
    ]
}

/// A custom channel's service, on this machine: the path of each post it is sent.
async fn channel_service() -> Result<(String, Arc<Mutex<Vec<String>>>), std::io::Error> {
    let posted: Arc<Mutex<Vec<String>>> = Arc::default();
    let app = {
        let posted = Arc::clone(&posted);
        Router::new().fallback(move |request: Request<Body>| {
            let posted = Arc::clone(&posted);
            async move {
                posted.lock().push(request.uri().path().to_string());
                StatusCode::OK
            }
        })
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((address, posted))
}

/// Custom channels are an Enterprise feature (#15174). While it is not active - on the
/// Community Edition, or under a license that leaves it out - a page to a custom channel is
/// not sent: its notification says why, in Node's words, nothing reaches the channel or the
/// project's webhook log, and it is counted as not sent, never as failed. Once it is active,
/// the page goes.
#[tokio::test]
async fn a_page_to_a_custom_channel_is_sent_only_while_custom_channels_are_active() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-workers-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    install(ledger.clone());
    let (service, posted) = channel_service().await?;
    let channel_url = format!("{service}/channel/secret-path");
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::new(),
        false,
        "https://oneuptime.example.com",
    )
    .with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Channels', $1) RETURNING _id"#,
    )
    .bind(format!("channels-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let about = |timeline: Uuid| NotificationAbout {
        project_id: Some(project_id),
        user_on_call_log_timeline_id: Some(timeline),
        ..NotificationAbout::default()
    };
    let payload = json!({ "eventType": "on-call.incident.created", "title": "Disk full" });

    // Not active: not sent, and the notification says why.
    let refused = sending_page(&pool, "customNotificationChannelId").await?;
    let out = dispatcher
        .send_custom_channel_page(
            &channel_url,
            Some("channel-secret"),
            Some("on-call.incident.created"),
            &payload,
            &about(refused),
        )
        .await;
    assert!(!out.sent, "{out:?}");
    assert_eq!(out.status_message, CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE);
    // What the page's run writes after counts nothing again.
    assert!(record_timeline_send_result_from(
        &pool,
        refused,
        "Error",
        CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE
    )
    .await?
    .is_none());

    // Active: the page goes to the channel.
    let sent = sending_page(&pool, "customNotificationChannelId").await?;
    let out = dispatcher
        .clone()
        .with_enterprise_features(Arc::new(EveryFeature))
        .send_custom_channel_page(
            &channel_url,
            Some("channel-secret"),
            Some("on-call.incident.created"),
            &payload,
            &about(sent),
        )
        .await;
    assert!(out.sent, "{out:?}");
    assert_eq!(*posted.lock(), ["/channel/secret-path"]);

    let refused_row: (String, String) = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
    )
    .bind(refused)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        refused_row,
        (
            "Error".to_string(),
            CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE.to_string()
        )
    );
    let sent_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#)
            .bind(sent)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sent_status, "Sent");
    // Custom channel pages MUST NOT write into project "WebhookLog" (A4-T5-11: avoids
    // leaking installation admin host/response details into project-scoped webhook logs).
    let logged: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "WebhookLog" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(logged, 0);

    let read = counted(&valkey, &ledger, &prefix, |read| {
        let pages = &read.on_call_pages_last_hour;
        pages.sent + pages.failed + pages.not_sent >= 2
    })
    .await?;
    let pages = &read.on_call_pages_last_hour;
    assert_eq!(
        (pages.sent, pages.failed, pages.not_sent),
        (1, 0, 1),
        "{read:?}"
    );
    // In OneUptime's own metrics: the page not sent was handed to nothing and took no time, and
    // the one sent was handed to the custom channel and timed.
    let not_sent = sent_as("custom_channel", "none", "global", "true", "not_sent");
    assert_eq!(SEND_COUNT.sum_of(&not_sent), 1.0);
    assert_eq!(SEND_DURATION.count_of(&not_sent), 0);
    let sent = sent_as(
        "custom_channel",
        "custom_channel",
        "global",
        "true",
        "success",
    );
    assert_eq!(SEND_COUNT.sum_of(&sent), 1.0);
    assert_eq!(SEND_DURATION.count_of(&sent), 1);
    Ok(())
}

/// On-call pages handed to a custom channel attach `notification.custom_channel.id` and
/// `notification.custom_channel.name` to `notification.send.count` and
/// `notification.send.duration` (both when refused as `not_sent` and when delivered).
#[tokio::test]
async fn a_page_to_a_custom_channel_labels_its_channel_id_and_name() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (service, posted) = channel_service().await?;
    let channel_url = format!("{service}/channel/labeled");
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::new(),
        false,
        "https://oneuptime.example.com",
    )
    .with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Labeled', $1) RETURNING _id"#,
    )
    .bind(format!("labeled-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let channel_id = Uuid::new_v4().to_string();
    let custom_channel = CustomChannelIdentity::of(&channel_id, Some("Ops Pager"));
    let payload = json!({ "eventType": "on-call.incident.created", "title": "API latency" });

    let refused = sending_page(&pool, "customNotificationChannelId").await?;
    let out = dispatcher
        .send_custom_channel_page(
            &channel_url,
            Some("channel-secret"),
            Some("on-call.incident.created"),
            &payload,
            &NotificationAbout {
                project_id: Some(project_id),
                user_on_call_log_timeline_id: Some(refused),
                custom_channel: custom_channel.clone(),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!out.sent, "{out:?}");

    let sent = sending_page(&pool, "customNotificationChannelId").await?;
    let out = dispatcher
        .clone()
        .with_enterprise_features(Arc::new(EveryFeature))
        .send_custom_channel_page(
            &channel_url,
            Some("channel-secret"),
            Some("on-call.incident.created"),
            &payload,
            &NotificationAbout {
                project_id: Some(project_id),
                user_on_call_log_timeline_id: Some(sent),
                custom_channel,
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(out.sent, "{out:?}");
    assert_eq!(*posted.lock(), ["/channel/labeled"]);

    let not_sent_labels = [
        (CHANNEL, "custom_channel"),
        (PROVIDER, "none"),
        (PROVIDER_CONFIG, "global"),
        (ON_CALL_PAGE, "true"),
        (OUTCOME, "not_sent"),
        (CUSTOM_CHANNEL_ID, channel_id.as_str()),
        (CUSTOM_CHANNEL_NAME, "Ops Pager"),
    ];
    assert_eq!(SEND_COUNT.sum_of(&not_sent_labels), 1.0);
    assert_eq!(SEND_DURATION.count_of(&not_sent_labels), 0);

    let sent_labels = [
        (CHANNEL, "custom_channel"),
        (PROVIDER, "custom_channel"),
        (PROVIDER_CONFIG, "global"),
        (ON_CALL_PAGE, "true"),
        (OUTCOME, "success"),
        (CUSTOM_CHANNEL_ID, channel_id.as_str()),
        (CUSTOM_CHANNEL_NAME, "Ops Pager"),
    ];
    assert_eq!(SEND_COUNT.sum_of(&sent_labels), 1.0);
    assert_eq!(SEND_DURATION.count_of(&sent_labels), 1);
    Ok(())
}

/// `A4-T5-11`: `send_custom_channel_page` loads the full `CustomNotificationChannel`
/// config, delivers via `ou_notifications::custom_channel::send_custom_channel`, records
/// `deliveryHealth` on success/failure, honors `isEnabled = false`, and NEVER inserts
/// into project `"WebhookLog"`.
#[tokio::test]
async fn a4_t5_11_custom_channel_page_records_delivery_health_and_never_leaks_webhook_log(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (service, posted) = channel_service().await?;
    let channel_url = format!("{service}/channel/admin-secret-path");
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::new(),
        false,
        "https://oneuptime.example.com",
    )
    .with_enterprise_features(Arc::new(EveryFeature))
    .with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'CC Health', $1) RETURNING _id"#,
    )
    .bind(format!("cc-health-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    // Seed enabled CustomNotificationChannel row (HTTP)
    let channel_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CustomNotificationChannel" (
               "version", "name", "transport", "webhookUrl", "secret", "isEnabled"
           ) VALUES (1, 'Ops Custom Pager', 'http', $1, 'sec-123', TRUE)
           RETURNING "_id""#,
    )
    .bind(&channel_url)
    .fetch_one(&pool)
    .await?;

    let tl_ok = sending_page(&pool, "customNotificationChannelId").await?;
    let out = dispatcher
        .send_custom_channel_page(
            "http://ignored-fallback.invalid",
            None,
            Some("on-call.incident.created"),
            &json!({ "eventType": "on-call.incident.created", "title": "CPU high" }),
            &NotificationAbout {
                project_id: Some(project_id),
                user_on_call_log_timeline_id: Some(tl_ok),
                custom_channel: CustomChannelIdentity::of(channel_id.to_string(), None),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(out.sent, "{out:?}");
    assert_eq!(*posted.lock(), ["/channel/admin-secret-path"]);
    assert!(
        !out.status_message.contains("admin-secret-path"),
        "status message must not leak URL: {}",
        out.status_message
    );

    // 1. deliveryHealth is recorded as working (`lastSucceededAt` set, `failingSince` null)
    let health_ok: Option<serde_json::Value> = sqlx::query_scalar(
        r#"SELECT "deliveryHealth" FROM "CustomNotificationChannel" WHERE "_id" = $1"#,
    )
    .bind(channel_id)
    .fetch_one(&pool)
    .await?;
    let health_ok = health_ok.ok_or("deliveryHealth must be populated")?;
    assert!(health_ok
        .get("lastSucceededAt")
        .and_then(|v| v.as_str())
        .is_some());
    assert!(health_ok.get("failingSince").is_none_or(|v| v.is_null()));

    // 2. Failing delivery (unroutable URL) records `failingSince` + `failure` in deliveryHealth
    sqlx::query(
        r#"UPDATE "CustomNotificationChannel" SET "webhookUrl" = 'http://127.0.0.1:1/down' WHERE "_id" = $1"#,
    )
    .bind(channel_id)
    .execute(&pool)
    .await?;
    let tl_err = sending_page(&pool, "customNotificationChannelId").await?;
    let out_err = dispatcher
        .send_custom_channel_page(
            &channel_url,
            None,
            Some("on-call.incident.created"),
            &json!({ "title": "Down" }),
            &NotificationAbout {
                project_id: Some(project_id),
                user_on_call_log_timeline_id: Some(tl_err),
                custom_channel: CustomChannelIdentity::of(channel_id.to_string(), None),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!out_err.sent);
    let health_err: Option<serde_json::Value> = sqlx::query_scalar(
        r#"SELECT "deliveryHealth" FROM "CustomNotificationChannel" WHERE "_id" = $1"#,
    )
    .bind(channel_id)
    .fetch_one(&pool)
    .await?;
    let health_err = health_err.ok_or("deliveryHealth must record failure")?;
    assert!(health_err
        .get("failingSince")
        .and_then(|v| v.as_str())
        .is_some());
    assert!(health_err.get("failure").and_then(|v| v.as_str()).is_some());

    // 3. Disabled channel returns NotSent without dialing
    sqlx::query(r#"UPDATE "CustomNotificationChannel" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(channel_id)
        .execute(&pool)
        .await?;
    let tl_off = sending_page(&pool, "customNotificationChannelId").await?;
    let out_off = dispatcher
        .send_custom_channel_page(
            &channel_url,
            None,
            Some("on-call.incident.created"),
            &json!({ "title": "Disabled" }),
            &NotificationAbout {
                project_id: Some(project_id),
                user_on_call_log_timeline_id: Some(tl_off),
                custom_channel: CustomChannelIdentity::of(channel_id.to_string(), None),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!out_off.sent);
    assert!(
        out_off.status_message.contains("is turned off"),
        "{}",
        out_off.status_message
    );

    // 4. ZERO project WebhookLog rows leaked across all 3 custom channel attempts!
    let leaked_logs: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "WebhookLog" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(leaked_logs, 0);
    Ok(())
}
