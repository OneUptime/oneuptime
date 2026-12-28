//! A page whose provider did not send it: the log of the SMS or call says so, with the provider's
//! reason (#17196, #17197), and so does the timeline of the person on call when the provider
//! refused it for good. One that is worth another try is left there as it is (#17752).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::routing::any;
use ou_notifications::messaging_push::{ExpoPlatform, UnifiedPushDeviceKeys};

use super::*;

const TO: &str = "+15552223333";
const FROM: &str = "+15550001111";

/// A page through an account of the project's own, and what becomes of it.
struct Page {
    provider: &'static str,
    settings: Value,
    secrets: Value,
    is_call: bool,
    /// What the provider answers, in turn.
    answers: Vec<(u16, Value)>,
    why: &'static str,
    another_try: AnotherTry,
}

/// A provider that gives `answers` in turn, and an answer of a sent message after them: where it
/// is, and how often it was asked.
async fn provider_answering(
    answers: Vec<(u16, Value)>,
) -> Result<(Url, Arc<AtomicUsize>), Box<dyn std::error::Error>> {
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&asked);
    let app = Router::new().fallback(any(move || {
        let count = counted.fetch_add(1, Ordering::SeqCst);
        let sent = (200, json!({ "data": { "id": "message-1" } }));
        let (status, answer) = answers.get(count).cloned().unwrap_or(sent);
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::IM_A_TEAPOT);
        async move { (status, Json(answer)) }
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((address, asked))
}

/// Telnyx is busy three times, for a reason of its own each time.
fn busy(status: u16) -> Vec<(u16, Value)> {
    ["First", "Second", "Third"]
        .map(|title| {
            (
                status,
                json!({ "errors": [{ "code": "1", "title": title }] }),
            )
        })
        .into()
}

#[tokio::test]
async fn a_page_its_provider_did_not_send_is_failed_with_the_reason(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let person = json!({ "email": "on-call@example.com", "name": "On Call" });
    let person = Uuid::parse_str(&seed_row(&pool, "", "User", person).await?)?;
    let project =
        json!({ "name": "Acme", "enableSmsNotifications": true, "enableCallNotifications": true });
    let project = seed_row(&pool, "", "Project", project).await?;
    let project_id = Uuid::parse_str(&project)?;
    let steps = [TwimlStep::Say {
        message: "Disk full".to_owned(),
    }];
    let telnyx = json!({ "fromNumber": FROM, "texmlApplicationId": "app-1" });

    for page in [
        Page {
            provider: "Vonage",
            settings: json!({ "apiKey": "key-1", "fromNumber": FROM }),
            secrets: json!({ "apiSecret": "the-secret-of-vonage" }),
            is_call: false,
            answers: vec![(
                200,
                json!({ "messages": [{ "status": "2", "error-text": "No the-secret-of-vonage" }] }),
            )],
            why: "Vonage did not send the SMS (No [redacted]). Check the provider's API Key, API Secret and From Number, and the number the SMS was sent to.",
            another_try: AnotherTry::Never,
        },
        Page {
            provider: "Azure Communication Services",
            settings: json!({ "endpoint": "https://acme.communication.azure.com", "fromNumber": FROM }),
            secrets: json!({ "accessKey": "YWNjZXNzIGtleQ==" }),
            is_call: false,
            answers: vec![(
                202,
                json!({ "value": [{ "successful": false, "errorMessage": "Invalid To phone number format." }] }),
            )],
            why: "Azure Communication Services did not send the SMS (Invalid To phone number format.). Check the provider's From Number and the number the SMS was sent to.",
            another_try: AnotherTry::Never,
        },
        Page {
            provider: "Telnyx",
            settings: telnyx.clone(),
            secrets: json!({ "apiKey": "key-1" }),
            is_call: false,
            answers: busy(503),
            why: "Telnyx returned HTTP 503: 1 - Third.",
            another_try: AnotherTry::Soon,
        },
        Page {
            provider: "Telnyx",
            settings: telnyx,
            secrets: json!({ "apiKey": "key-1" }),
            is_call: true,
            answers: busy(429),
            why: "Telnyx returned HTTP 429: 1 - Third.",
            another_try: AnotherTry::Soon,
        },
    ] {
        let account = json!({
            "name": page.provider, "providerType": page.provider, "usedFor": "Calls and SMS",
            "providerConfig": page.settings, "providerSecrets": page.secrets.to_string(),
        });
        let account = seed_row(&pool, &project, "ProjectCallSMSConfig", account).await?;
        let timeline = seed_timeline(&pool, project_id, person, "Sending", "Sending").await?;
        let times = page.answers.len();
        let (provider, asked) = provider_answering(page.answers).await?;
        let mut dispatcher = ChannelDispatcher::new(
            pool.clone(),
            None,
            &EnvSource::new(),
            false,
            "https://oneuptime.example.com",
        );
        dispatcher.alternative_dispatcher =
            std::mem::take(&mut dispatcher.alternative_dispatcher).asking_instead(provider);
        let about = NotificationAbout {
            project_id: Some(project_id),
            project_call_sms_config_id: Some(Uuid::parse_str(&account)?),
            user_on_call_log_timeline_id: Some(timeline),
            ..NotificationAbout::default()
        };
        let outcome = if page.is_call {
            dispatcher
                .make_call(TO, "Disk full", &steps, &about)
                .await
        } else {
            dispatcher.send_sms(TO, "Disk full", &about).await
        };
        assert!(!outcome.sent, "{}", page.why);
        assert_eq!(outcome.status_message, page.why);
        assert_eq!(outcome.another_try, page.another_try, "{}", page.why);
        assert_eq!(asked.load(Ordering::SeqCst), times, "{}", page.why);

        let log = if page.is_call {
            r#"SELECT "status", "statusMessage" FROM "CallLog" WHERE "userOnCallLogTimelineId" = $1"#
        } else {
            r#"SELECT "status", "statusMessage" FROM "SmsLog" WHERE "userOnCallLogTimelineId" = $1"#
        };
        let shown =
            r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#;
        let failed = ("Error", page.why);
        let on_page = if page.another_try == AnotherTry::Never {
            failed
        } else {
            ("Sending", "Sending")
        };
        for (written, (status, line)) in [(log, failed), (shown, on_page)] {
            let written: (String, String) = sqlx::query_as(written)
                .bind(timeline)
                .fetch_one(&pool)
                .await?;
            assert_eq!(written, (status.to_owned(), line.to_owned()));
        }
    }
    Ok(())
}

/// A fake provider that serves raw `(status, body)` responses in turn.
async fn raw_provider_answering(
    answers: Vec<(u16, String)>,
) -> Result<String, Box<dyn std::error::Error>> {
    let asked = Arc::new(AtomicUsize::new(0));
    let app = Router::new().fallback(any(move || {
        let count = asked.fetch_add(1, Ordering::SeqCst);
        let (status, body) = answers
            .get(count)
            .cloned()
            .unwrap_or((500, "<html>unexpected</html>".to_owned()));
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        async move { (status, body) }
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok(base)
}

#[tokio::test]
async fn a_refused_whatsapp_or_push_page_writes_plain_words_and_never_raw_answers(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let person = json!({ "email": "on-call-wa@example.com", "name": "On Call" });
    let person = Uuid::parse_str(&seed_row(&pool, "", "User", person).await?)?;
    let project = json!({
        "name": "Acme",
        "enableWhatsAppNotifications": true,
    });
    let project_id = Uuid::parse_str(&seed_row(&pool, "", "Project", project).await?)?;
    let wa_token = "EAAG-secret-whatsapp-token-9876";
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "metaWhatsAppAccessToken" = $1, "metaWhatsAppPhoneNumberId" = '10987654321'
           WHERE "_id" = $2"#,
    )
    .bind(wa_token)
    .bind(GLOBAL_CONFIG_ID)
    .execute(&pool)
    .await?;

    let meta_base = raw_provider_answering(vec![
        (
            400,
            json!({ "error": { "code": 131_026, "message": "Message undeliverable" } }).to_string(),
        ),
        (
            401,
            json!({ "error": { "code": 190, "message": format!("Token {wa_token} expired") } })
                .to_string(),
        ),
        (
            400,
            json!({ "error": { "code": 132_001, "type": "OAuthException" } }).to_string(),
        ),
        (502, "<html>Bad Gateway</html>".to_owned()),
    ])
    .await?;
    let mut wa_client = WhatsAppClient::new(&meta_base);
    wa_client.tries.most = 1;

    let expo_base = raw_provider_answering(vec![
        (400, "<html>Bad Request</html>".to_owned()),
        (
            400,
            json!({
                "errors": [{
                    "code": "VALIDATION_ERROR",
                    "message": "Invalid ExponentPushToken[secretToken123]"
                }]
            })
            .to_string(),
        ),
        (
            400,
            json!({ "message": "internal host 10.0.0.7" }).to_string(),
        ),
    ])
    .await?;
    let expo_client = ExpoPushClient::new(
        format!("{expo_base}/send"),
        format!("{expo_base}/receipts"),
        None,
    )
    .with_first_wait(Duration::from_millis(1));

    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::new(),
        false,
        "https://oneuptime.example.com",
    )
    .with_whatsapp_client(wa_client)
    .with_expo_push_client(expo_client)
    .with_ssrf_policy(local_ssrf_policy());

    let expected_undeliverable =
        "Meta error 131026: Meta could not deliver the message to this number, for example because it does not use WhatsApp.";
    for (expected_msg, expected_try) in [
        (expected_undeliverable, AnotherTry::Never),
        ("Token [redacted] expired", AnotherTry::Never),
        ("Failed to send WhatsApp message.", AnotherTry::Never),
        ("Failed to send WhatsApp message.", AnotherTry::Soon),
    ] {
        let timeline = seed_timeline(&pool, project_id, person, "Sending", "Sending").await?;
        let about = NotificationAbout {
            project_id: Some(project_id),
            user_on_call_log_timeline_id: Some(timeline),
            ..NotificationAbout::default()
        };
        let outcome = dispatcher
            .send_whatsapp(
                TO,
                "incident_created",
                "en",
                "Incident",
                &[],
                &HashMap::new(),
                "Incident",
                &about,
            )
            .await;
        assert!(!outcome.sent, "{expected_msg}");
        assert_eq!(outcome.status_message, expected_msg);
        assert_eq!(outcome.another_try, expected_try);
        assert!(
            !outcome.status_message.contains('{')
                && !outcome.status_message.contains("<html")
                && !outcome.status_message.contains(wa_token),
            "{}",
            outcome.status_message
        );
        let log_msg: String = sqlx::query_scalar(
            r#"SELECT "statusMessage" FROM "WhatsAppLog" WHERE "userOnCallLogTimelineId" = $1"#,
        )
        .bind(timeline)
        .fetch_one(&pool)
        .await?;
        assert_eq!(log_msg, expected_msg);
        let timeline_row: (String, String) = sqlx::query_as(
            r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
        )
        .bind(timeline)
        .fetch_one(&pool)
        .await?;
        if expected_try == AnotherTry::Never {
            assert_eq!(timeline_row, ("Error".to_owned(), expected_msg.to_owned()));
        } else {
            assert_eq!(timeline_row, ("Sending".to_owned(), "Sending".to_owned()));
        }
    }

    // Expo push refusals (HTML, then JSON error with token) and UnifiedPush refusal (silent body).
    let device = UnifiedPushDeviceKeys::generate()?;
    let unified_sub = json!({
        "endpoint": format!("{expo_base}/up"),
        "keys": { "p256dh": device.p256dh, "auth": device.auth },
    })
    .to_string();
    for (device_type, device_name, token, expected_msg) in [
        (
            "ios",
            "Expo HTML",
            "ExponentPushToken[ok1]",
            "ExpoPush returned HTTP 400.",
        ),
        (
            "ios",
            "Expo JSON",
            "ExponentPushToken[ok2]",
            "ExpoPush returned HTTP 400: Invalid [push token]",
        ),
        (
            "unifiedpush",
            "UnifiedPush Phone",
            unified_sub.as_str(),
            "UnifiedPush returned HTTP 400.",
        ),
    ] {
        let timeline = seed_timeline(&pool, project_id, person, "Sending", "Sending").await?;
        let about = NotificationAbout {
            project_id: Some(project_id),
            user_on_call_log_timeline_id: Some(timeline),
            ..NotificationAbout::default()
        };
        let outcome = dispatcher
            .send_push(
                ExpoPushTarget {
                    to: token.to_owned(),
                    title: "Incident".to_owned(),
                    body: "API down".to_owned(),
                    url: None,
                    level: PushDeliveryLevel::Critical,
                    sound_name: None,
                    volume: None,
                    platform: ExpoPlatform::Ios,
                    category_id: None,
                    data: BTreeMap::new(),
                },
                Some(device_type),
                Some(device_name),
                &about,
            )
            .await;
        assert!(!outcome.sent, "{device_type}");
        assert_eq!(outcome.status_message, expected_msg);
        assert!(
            !outcome.status_message.contains('{')
                && !outcome.status_message.contains("<html")
                && !outcome.status_message.contains("10.0.0.7")
                && !outcome.status_message.contains("secretToken123"),
            "{}",
            outcome.status_message
        );
        let push_log_msg: String = sqlx::query_scalar(
            r#"SELECT "statusMessage" FROM "PushNotificationLog" WHERE "projectId" = $1 AND "deviceName" = $2"#,
        )
        .bind(project_id)
        .bind(device_name)
        .fetch_one(&pool)
        .await?;
        assert_eq!(push_log_msg, expected_msg);
        let timeline_row: (String, String) = sqlx::query_as(
            r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
        )
        .bind(timeline)
        .fetch_one(&pool)
        .await?;
        assert_eq!(timeline_row, ("Error".to_owned(), expected_msg.to_owned()));
    }
    Ok(())
}
