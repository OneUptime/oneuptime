//! What a test page says to the person it reaches (#17995): that it is a test and nothing is
//! wrong, what it tests and who sent it, on every channel and in the language they read. A local
//! server stands in for the services that take the messages to phones and chats.

use crate::blocked_project_pages_pg::written;
use crate::chat_pages_pg::said as said_in_slack;
use crate::on_call_world::{
    run_sql, Kind, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, DAN, PROJECT,
};
use crate::page_calls_pg::{speak_with, Heard, JOANNA, PAUSE, VICKI};
use crate::page_words_pg::{without_ids, ANSWER};
use crate::teams_world::said as said_in_teams;
use crate::who_is_told_pg::{add_monitor, monitor_steps};
use crate::who_is_told_readers_pg::opens;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::{Json, Router};
use ou_config::EnvSource;
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_notifications::messaging_push::{ExpoPushClient, TelegramClient, WhatsAppClient};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::fake_microsoft::FakeMicrosoft;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

/// What the services were sent since the last look: the path of each request, and what it said.
#[derive(Debug, Clone, Default)]
struct Services(Arc<Mutex<Vec<(String, Value)>>>);

/// Takes a message, and answers what each of the services does.
async fn take(State(services): State<Services>, uri: Uri, body: Bytes) -> Json<Value> {
    // Twilio is sent a form, and Expo a list of messages.
    let message: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
        url::form_urlencoded::parse(&body)
            .map(|(name, value)| (name.to_string(), json!(value)))
            .collect()
    });
    services.0.lock().push((uri.path().to_string(), message));
    Json(json!({
        "channel": "D1", "data": [{ "status": "ok", "id": "ticket-1" }], "id": "message-1",
        "messages": [{ "id": "wamid.1" }], "ok": true, "result": { "message_id": 7 },
        "sid": "SM1", "ts": "1.1",
    }))
}

impl Services {
    /// Has everything that the server sends people go here, and connects the project to all of it.
    async fn stand_in(world: &mut OnCallWorld) -> TestResult<Self> {
        let services = Self::default();
        let app = Router::new().fallback(take).with_state(services.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move { axum::serve(listener, app).await });
        let entra = FakeMicrosoft::start().await?;
        let live = LiveNotificationDispatcher::clone(&world.live)
            .with_env(EnvSource::from_pairs(FakeMicrosoft::settings()))
            .with_twilio_base_url(address.clone())
            .with_telegram_client(TelegramClient::new(address.clone()))
            .with_whatsapp_client(WhatsAppClient::new(address.clone()))
            .with_slack_client(SlackClient::new(address.clone(), false))
            .with_teams_client(entra.client())
            .with_expo_push_client(ExpoPushClient::new(
                format!("{address}/push"),
                address.clone(),
                None,
            ));
        world.live = Arc::new(live);
        speak_with(world, Some(JOANNA)).await?;
        let settings = r#"
            UPDATE "GlobalConfig" SET
                "telegramBotToken" = 'token', "telegramBotUsername" = 'acme_bot',
                "metaWhatsAppAccessToken" = 'token', "metaWhatsAppPhoneNumberId" = 'phone-1';
            UPDATE "Project" SET
                "enableSmsNotifications" = true, "enableCallNotifications" = true,
                "enableTelegramNotifications" = true, "enableWhatsAppNotifications" = true;"#;
        run_sql(&world.pool, settings.to_string()).await?;
        for (workspace, misc) in [
            ("Slack", json!({})),
            ("MicrosoftTeams", json!({ "serviceUrl": address })),
            (
                "Mattermost",
                json!({ "serverUrl": address, "botUserId": "bot" }),
            ),
        ] {
            let connection = json!({
                "projectId": PROJECT, "workspaceType": workspace, "authToken": "made-up-bot-token",
                "workspaceProjectId": "T1", "miscData": misc,
            });
            written(&world.pool, "WorkspaceProjectAuthToken", connection).await?;
        }
        Ok(services)
    }

    /// What the one request to a path that ends with `path` said.
    fn sent(&self, path: &str) -> TestResult<Value> {
        let sent = self.0.lock();
        let there: Vec<&Value> = sent
            .iter()
            .filter(|(to, _)| to.ends_with(path))
            .map(|(_, message)| message)
            .collect();
        match there[..] {
            [message] => Ok(message.clone()),
            _ => Err(format!("{} to {path}: {sent:?}", there.len()).into()),
        }
    }

    /// Checks that the one test which was sent since the last look said `words`, and nothing
    /// besides, on every channel.
    fn said(&self, words: &Words) -> TestResult {
        let Words {
            headline,
            what,
            sent_by,
            ask,
            acknowledge,
            ..
        } = words;
        let text = self.sent("/Messages.json")?;
        assert_eq!(
            without_ids(&text["Body"]),
            format!("{} {ANSWER}", words.text)
        );

        let call = self.sent("/Calls.json")?;
        let [who_calls, greeting, question, tested, no_key] = words.call;
        assert_eq!(
            Heard::from_script(call["Twiml"].as_str().unwrap_or_default())?,
            Heard::by(
                words.voice,
                &[
                    who_calls, greeting, question, tested, PAUSE, greeting, tested, question,
                    no_key
                ]
            )
        );

        let push = self.sent("/push")?;
        let push = &push[0];
        assert_eq!(
            [&push["title"], &push["body"]],
            [&json!(headline), &json!(what)]
        );
        assert_eq!(push["categoryId"], "ON_CALL_TEST_PAGE");
        let data = &push["data"];
        assert_eq!(data["type"], "test-page");
        assert_eq!(data["entityType"], "test-page");
        assert_eq!(data["projectId"], json!(PROJECT));
        let message = data["entityId"].as_str().ok_or("no message")?;
        let opens = data["url"].as_str().ok_or("no link")?;
        assert!(
            opens.contains(&format!("/acknowledge-page/{message}")),
            "{opens}"
        );

        let telegram = self.sent("/sendMessage")?;
        assert_eq!(
            without_ids(&telegram["text"]),
            format!("🧪 <b>{headline}</b>\n\n{what}\n\n👤 {sent_by}\n\n{ask}\n✅ <a href=\"{ANSWER}\">{acknowledge}</a>")
        );

        // What Meta approved, word for word, for everybody.
        let whatsapp = self.sent("/phone-1/messages")?;
        assert_eq!(
            whatsapp["template"],
            json!({ "name": "oneuptime_test_notification", "language": { "code": "en" } })
        );

        let in_a_chat =
            format!("🧪 {headline}\n\n{what}\n\n👤 {sent_by}\n\n{ask}\n\n✅ {acknowledge}");
        let slack = self.sent("/chat.postMessage")?;
        assert_eq!(said_in_slack(&slack), in_a_chat);
        assert_eq!(slack["text"], json!(headline));
        let teams = self.sent("/activities")?;
        let card = &teams["attachments"][0]["content"];
        assert_eq!(said_in_teams(card), in_a_chat);
        let mattermost = self.sent("/api/v4/posts")?;
        assert_eq!(
            without_ids(&mattermost["message"]),
            format!("🧪 **{headline}**\n\n{what}\n\n👤 {sent_by}\n\n{ask}\n\n✅ [{acknowledge}]({ANSWER})")
        );
        self.0.lock().clear();
        Ok(())
    }
}

/// Has `person` reached on every channel at once about a critical incident or alert, beside the
/// email that everybody gets.
async fn reached_everywhere(world: &OnCallWorld, person: Uuid) -> TestResult {
    let verified = json!({ "verificationCode": "123456" });
    let methods = [
        ("UserSMS", "userSmsId", "phone", "+15551230001"),
        ("UserCall", "userCallId", "phone", "+15551230002"),
        ("UserWhatsApp", "userWhatsAppId", "phone", "+15551230003"),
        (
            "UserPush",
            "userPushId",
            "deviceToken",
            "ExponentPushToken[1]",
        ),
        ("UserTelegram", "userTelegramId", "telegramChatId", "chat-1"),
        ("UserSlack", "userSlackId", "slackUserId", "U1"),
        (
            "UserMicrosoftTeams",
            "userMicrosoftTeamsId",
            "microsoftTeamsUserId",
            "29:1",
        ),
        (
            "UserMattermost",
            "userMattermostId",
            "mattermostUserId",
            "mm1",
        ),
    ];
    for (table, column, address_column, address) in methods {
        let mut method = match table {
            "UserPush" => json!({ "deviceType": "iOS" }),
            "UserSlack" | "UserMicrosoftTeams" | "UserMattermost" => json!({}),
            _ => verified.clone(),
        };
        method["projectId"] = json!(PROJECT);
        method["userId"] = json!(person);
        method["isVerified"] = json!(true);
        method[address_column] = json!(address);
        let method = written(&world.pool, table, method).await?;
        for (kind, rule_type) in [
            (Kind::Incident, "When incident on-call policy is executed"),
            (Kind::Alert, "When alert on-call policy is executed"),
        ] {
            let rule = json!({
                "projectId": PROJECT, "userId": person, column: method, "ruleType": rule_type,
                kind.severity_column(): kind.severity(Severity::Critical),
                "notifyAfterMinutes": 0, "isOptOut": false,
            });
            written(&world.pool, "UserNotificationRule", rule).await?;
        }
    }
    Ok(())
}

/// What a test page says, piece by piece.
struct Words {
    subject: &'static str,
    headline: &'static str,
    /// That nothing is wrong, and what is tested.
    what: &'static str,
    sent_by: &'static str,
    ask: &'static str,
    acknowledge: &'static str,
    text: &'static str,
    /// Who calls, that it is a test, which key ends it, what is tested, and what is said to
    /// whoever presses none.
    call: [&'static str; 5],
    voice: Option<&'static str>,
}

const TO_HERSELF: Words = Words {
    subject: "TEST page from Acme: nothing is wrong",
    headline: "TEST page from OneUptime",
    what: "Nothing is wrong. This tests how Acme pages you for an incident of severity Critical.",
    sent_by: "You sent yourself this test page.",
    ask: "Acknowledge it to finish the test.",
    acknowledge: "Acknowledge test page",
    text: "TEST page from OneUptime for Acme: nothing is wrong. Acknowledge:",
    call: [
        "This is a call from Acme.",
        "This is a test page. Nothing is wrong.",
        "To acknowledge this test page, press 1.",
        "This tests how Acme pages you for an incident of severity Critical.",
        "You did not press a key, so this test page is not acknowledged. Good bye.",
    ],
    voice: Some(JOANNA),
};

/// Of a policy, for its alerts.
const OF_A_POLICY: Words = Words {
    what: "Nothing is wrong. This tests how Acme pages you for an alert of severity Critical.",
    sent_by: "Ada Lovelace is testing the on-call policy Primary, which pages you.",
    call: [
        "This is a call from Acme.",
        "This is a test page. Nothing is wrong.",
        "To acknowledge this test page, press 1.",
        "This tests how Acme pages you for an alert of severity Critical.",
        "You did not press a key, so this test page is not acknowledged. Good bye.",
    ],
    ..TO_HERSELF
};

/// Of all that a monitor's failure pages.
const OF_A_DRILL: Words = Words {
    sent_by: "Ada Lovelace is testing the on-call policy Payments, which pages you.",
    ..TO_HERSELF
};

/// To somebody who reads German, for alerts.
const TO_A_GERMAN: Words = Words {
    subject: "TEST-Alarmierung von Acme: Alles in Ordnung",
    headline: "TEST-Alarmierung von OneUptime",
    what: "Alles in Ordnung. Damit wird getestet, wie Acme Sie bei einer Warnung mit dem Schweregrad Critical alarmiert.",
    sent_by: "Ada Lovelace hat Ihnen diese Test-Alarmierung gesendet.",
    ask: "Bestätigen Sie sie, um den Test abzuschließen.",
    acknowledge: "Test-Alarmierung bestätigen",
    text: "TEST-Alarmierung von OneUptime für Acme: Alles in Ordnung. Bestätigen:",
    call: [
        "Dies ist ein Anruf von Acme.",
        "Dies ist eine Test-Alarmierung. Alles in Ordnung.",
        "Um diese Test-Alarmierung zu bestätigen, drücken Sie 1.",
        "Damit wird getestet, wie Acme Sie bei einer Warnung mit dem Schweregrad Critical alarmiert.",
        "Sie haben keine Taste gedrückt, daher ist diese Test-Alarmierung nicht bestätigt. Auf Wiederhören.",
    ],
    voice: Some(VICKI),
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_test_page_says_what_it_tests_and_who_sent_it_on_every_channel() -> TestResult {
    let mut world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let services = Services::stand_in(&mut world).await?;
    for person in [ADA, BOB, CAT, DAN] {
        reached_everywhere(&world, person).await?;
    }
    let reads_german = format!(r#"UPDATE "User" SET "language" = 'de' WHERE "_id" = '{BOB}'"#);
    run_sql(&world.pool, reads_german).await?;
    let primary = world.policy("Primary", &[(&[CAT], 5)]).await?;
    let payments = world.policy("Payments", &[(&[DAN], 5)]).await?;
    let offline = json!({
        "projectId": PROJECT, "name": "Offline", "slug": "offline", "color": "#dc2626",
        "priority": 3, "isOfflineState": true,
    });
    let offline = written(&world.pool, "MonitorStatus", offline).await?;
    let down = opens(
        Kind::Incident,
        "down",
        "{{monitorName}} is down",
        &[payments],
    );
    let steps = monitor_steps(offline, Some(down), None);
    let of_the_project = (PROJECT, offline);
    let monitor = add_monitor(
        &world.pool,
        of_the_project,
        "Checkout",
        "Website",
        false,
        steps,
    )
    .await?;

    let of_alerts = Kind::Alert.severity(Severity::Critical);
    for (path, asks, person, words) in [
        (
            "page-person",
            json!({
                "recordKind": "Incident",
                "severityId": Kind::Incident.severity(Severity::Critical),
            }),
            "ada",
            TO_HERSELF,
        ),
        (
            "page-person",
            json!({ "userId": BOB, "recordKind": "Alert", "severityId": of_alerts }),
            "bob",
            TO_A_GERMAN,
        ),
        (
            "page-policy",
            json!({ "policyId": primary, "recordKind": "Alert", "severityId": of_alerts }),
            "cat",
            OF_A_POLICY,
        ),
        (
            "fire-drill/start",
            json!({ "monitorId": monitor, "eventKey": "offline:Incident:down:0" }),
            "dan",
            OF_A_DRILL,
        ),
    ] {
        let path = format!("/on-call-test-page/{path}");
        let (status, answer) = world.send(ADA, Method::POST, &path, Some(&asks)).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        on_their_way::finish().await;
        services.said(&words)?;
        let letters = world.mail.letters();
        let [letter] = &letters[..] else {
            return Err(format!("{} emails after {path}", letters.len()).into());
        };
        assert!(letter.to.starts_with(person), "{}", letter.to);
        assert_eq!(letter.subject, words.subject);
        for shown in [
            words.headline,
            words.what,
            words.sent_by,
            words.ask,
            words.acknowledge,
        ] {
            assert!(letter.html.contains(shown), "no {shown}: {}", letter.html);
        }
        world.mail.empty();
    }

    // Nobody wrote anything to the people it pages.
    let runs: Vec<(Option<String>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "pageMessage", "createdByUserId" FROM "OnCallDutyPolicyExecutionLog""#,
    )
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(runs, [const { (None, Some(ADA)) }; 4]);
    Ok(())
}
