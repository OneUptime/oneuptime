//! A page whose provider did not send it: the log of the SMS or call says so, with the provider's
//! reason (#17196, #17197), and so does the timeline of the person on call when the provider
//! refused it for good. One that is worth another try is left there as it is (#17752).

use std::sync::atomic::{AtomicUsize, Ordering};

use axum::routing::any;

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
                .make_call(TO, "Disk full", &steps, "en", None, &about)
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
