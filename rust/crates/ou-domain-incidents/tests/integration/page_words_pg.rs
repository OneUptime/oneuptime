//! What a page says to the person it reaches: on every channel in the language they picked
//! (#17289), what it affects (#17288), and who asked for it or that others respond (#17066). And
//! what the on-call log says of a message that went out (#17050). A local server stands in for
//! the services that take the messages to phones and chats.

use crate::blocked_project_pages_pg::{written, EveryFeature};
use crate::on_call_world::{
    policies_json, run_sql, signed_in, Kind, OnCallWorld, Severity, State, TestResult, BOB, CAT,
    DAN, PROJECT,
};
use axum::body::Bytes;
use axum::extract::State as AxumState;
use axum::{Json, Router};
use ou_db_pg::InteractionProps;
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_notifications::messaging_push::{ExpoPushClient, TelegramClient};
use ou_notifications::slack::SlackClient;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

/// Where a message's links to acknowledge and escalate lead, without the letters of each.
pub(crate) const ANSWER: &str = "https://oneuptime.example.com/l/";

/// What the services were sent: to whom, and the message.
#[derive(Debug, Clone, Default)]
struct Services {
    sent: Arc<Mutex<Vec<(String, Value)>>>,
    /// The company's own app, which a custom channel sends everybody's pages to.
    app: Uuid,
}

/// What a Slack message says, as whoever reads it sees it: a link by its text, and nothing bold.
fn said(body: &Value) -> String {
    let blocks = body["blocks"].as_array().into_iter().flatten();
    let texts: Vec<&str> = blocks
        .filter_map(|block| block.pointer("/text/text")?.as_str())
        .collect();
    let text = texts.join("\n\n");
    let mut said = String::new();
    let mut rest = text.as_str();
    while let Some((before, link)) = rest.split_once('<') {
        let Some((link, after)) = link.split_once('>') else {
            break;
        };
        said.push_str(before);
        said.push_str(link.split_once('|').map_or(link, |(_, text)| text));
        rest = after;
    }
    (said + rest).replace('*', "")
}

/// Takes a message, and answers what each of the services does.
async fn take(AxumState(services): AxumState<Services>, body: Bytes) -> Json<Value> {
    // Twilio is sent a form, and Expo a list of messages.
    let message: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
        url::form_urlencoded::parse(&body)
            .map(|(name, value)| (name.to_string(), json!(value)))
            .collect()
    });
    let message = message.get(0).cloned().unwrap_or(message);
    let to = ["To", "to", "chat_id", "channel"]
        .into_iter()
        .find_map(|name| message.get(name)?.as_str())
        .or_else(|| message["user"]["email"].as_str());
    let to = to.unwrap_or_default().to_string();
    services.sent.lock().push((to, message));
    Json(json!({
        "channel": "D1", "data": [{ "status": "ok", "id": "ticket-1" }], "ok": true,
        "result": { "message_id": 7 }, "sid": "SM1", "ts": "1.1",
    }))
}

impl Services {
    /// Has the job that sends people the later messages of a page send them here.
    async fn stand_in(world: &mut OnCallWorld) -> TestResult<Self> {
        let mut services = Self::default();
        let app = Router::new().fallback(take).with_state(services.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", listener.local_addr()?);
        let channel = json!({
            "name": "CorpoApp", "transport": "http", "secret": "channel-secret",
            "webhookUrl": address, "isEnabled": true, "mqttRetain": false,
        });
        services.app = written(&world.pool, "CustomNotificationChannel", channel).await?;
        tokio::spawn(async move { axum::serve(listener, app).await });
        let live = LiveNotificationDispatcher::clone(&world.live)
            .with_twilio_base_url(address.clone())
            .with_telegram_client(TelegramClient::new(address.clone()))
            .with_slack_client(SlackClient::new(address.clone(), false))
            .with_expo_push_client(ExpoPushClient::new(address.clone(), address, None))
            .with_enterprise_features(Arc::new(EveryFeature));
        world.live = Arc::new(live);
        let settings = r#"
            UPDATE "GlobalConfig" SET
                "telegramBotToken" = 'token', "telegramBotUsername" = 'acme_bot',
                "twilioAccountSID" = 'AC1', "twilioAuthToken" = 'token',
                "twilioPrimaryPhoneNumber" = '+15550007777';
            UPDATE "Project" SET
                "enableSmsNotifications" = true, "enableTelegramNotifications" = true;"#;
        run_sql(&world.pool, settings.to_string()).await?;
        let slack = json!({
            "projectId": PROJECT, "workspaceType": "Slack", "authToken": "made-up-bot-token",
            "workspaceProjectId": "T1", "miscData": {},
        });
        written(&world.pool, "WorkspaceProjectAuthToken", slack).await?;
        Ok(services)
    }

    /// The one message that was sent `to`.
    fn sent(&self, to: &str) -> TestResult<Value> {
        let sent = self.sent.lock();
        let theirs: Vec<&Value> = sent
            .iter()
            .filter(|(address, _)| address == to)
            .map(|(_, message)| message)
            .collect();
        match theirs[..] {
            [message] => Ok(message.clone()),
            _ => Err(format!("{} messages to {to}: {sent:?}", theirs.len()).into()),
        }
    }
}

/// `text` without the letters of its short links, which are other ones each time.
pub(crate) fn without_ids(text: &Value) -> String {
    let mut parts = text.as_str().unwrap_or_default().split("/l/");
    let first = parts.next().unwrap_or_default().to_string();
    parts.fold(first, |said, rest| {
        said + "/l/" + rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric())
    })
}

/// Has `person` reached five minutes after a page about a critical incident by text message, on
/// their phone, in Telegram, in Slack and through the company's `app` too.
async fn reached_everywhere(
    world: &OnCallWorld,
    person: Uuid,
    name: &str,
    app: Uuid,
) -> TestResult {
    let mut rules = vec![("customNotificationChannelId", app)];
    let methods = [
        (
            "UserSMS",
            "userSmsId",
            json!({ "phone": format!("+1555123{name}"), "verificationCode": "123456" }),
        ),
        (
            "UserPush",
            "userPushId",
            json!({ "deviceToken": format!("ExponentPushToken[{name}]"), "deviceType": "iOS" }),
        ),
        (
            "UserTelegram",
            "userTelegramId",
            json!({ "telegramChatId": format!("chat-{name}"), "verificationCode": "123456" }),
        ),
        (
            "UserSlack",
            "userSlackId",
            json!({ "slackUserId": format!("U-{name}") }),
        ),
    ];
    for (table, column, mut method) in methods {
        method["projectId"] = json!(PROJECT);
        method["userId"] = json!(person);
        method["isVerified"] = json!(true);
        rules.push((column, written(&world.pool, table, method).await?));
    }
    for (column, method) in rules {
        let rule = json!({
            "projectId": PROJECT, "userId": person, column: method,
            "ruleType": "When incident on-call policy is executed",
            "incidentSeverityId": Kind::Incident.severity(Severity::Critical),
            "notifyAfterMinutes": 5, "isOptOut": false,
        });
        written(&world.pool, "UserNotificationRule", rule).await?;
    }
    Ok(())
}

/// What a page about a critical incident says besides its email, piece by piece.
struct Words {
    text: &'static str,
    /// The title and the body of the push.
    push: [&'static str; 2],
    headline: &'static str,
    severity: &'static str,
    why: &'static str,
    open: &'static str,
    /// Telegram's word for the link that acknowledges, and Slack's.
    tap: &'static str,
    acknowledge: &'static str,
    escalate: &'static str,
}

const GERMAN: Words = Words {
    text: "OneUptime: Kritischer Vorfall #1 im Projekt Acme: Checkout down. Bestätigen oder eskalieren:",
    push: [
        "Neuer Vorfall #1: Checkout down",
        "Schweregrad: Kritischer Vorfall\nNeuer Vorfall: #1 (Checkout down) in Acme. Tippen Sie für Details.",
    ],
    headline: "Neuer Vorfall für Sie",
    severity: "Schweregrad: Kritischer Vorfall",
    why: "Sie erhalten diese Nachricht, weil Sie Bereitschaft haben.",
    open: "Vorfall in OneUptime ansehen",
    tap: "Zum Bestätigen tippen",
    acknowledge: "Bestätigen",
    escalate: "Keine Zeit? Eskalieren",
};

const ENGLISH: Words = Words {
    text: "OneUptime: Critical Incident #1 in Acme: Checkout down. Ack or escalate:",
    push: [
        "New Incident #1: Checkout down",
        "Severity: Critical Incident\nA new incident has been created: #1 (Checkout down) in Acme. Click to view details.",
    ],
    headline: "New incident assigned to you",
    severity: "Severity: Critical Incident",
    why: "You're getting this because you're on call.",
    open: "View incident in OneUptime",
    tap: "Tap to acknowledge",
    acknowledge: "Acknowledge",
    escalate: "Can't take it? Escalate",
};

/// Bob reads OneUptime in German, and Cat picked no language.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everybody_is_paged_in_their_language_on_every_channel() -> TestResult {
    let mut world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let services = Services::stand_in(&mut world).await?;
    // The names a new project starts with, which are said in the person's language too.
    let names = format!(
        r#"UPDATE "IncidentSeverity" SET "name" = 'Critical Incident' WHERE "name" = 'Critical';
           UPDATE "IncidentState" SET "name" = 'Identified' WHERE "isCreatedState";
           UPDATE "User" SET "language" = 'de' WHERE "_id" = '{BOB}';"#
    );
    run_sql(&world.pool, names).await?;
    reached_everywhere(&world, BOB, "0001", services.app).await?;
    reached_everywhere(&world, CAT, "0002", services.app).await?;
    let policy = world.policy("Primary", &[(&[BOB, CAT], 30)]).await?;
    let incident = world
        .open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    world.wait_for_people(Kind::Incident, incident, 2).await?;
    world.person_page_job(5).await?;

    let mut subjects = world.mail.sent();
    subjects.sort();
    let subject = |person: &str, subject: &str| (person.to_string(), subject.to_string());
    assert_eq!(
        subjects,
        [
            subject(
                "bob",
                "HANDLUNG ERFORDERLICH: Vorfall #1 erstellt - Checkout down"
            ),
            subject(
                "cat",
                "ACTION REQUIRED: Incident #1 created - Checkout down"
            ),
        ]
    );
    let words_of_emails = [
        (
            "bob",
            [
                "Kritischer Vorfall",
                "Identifiziert",
                "Keine Ressourcen ermittelt",
                "Vorfall bestätigen",
            ],
        ),
        (
            "cat",
            [
                "Critical Incident",
                "Identified",
                "No resources identified",
                "Acknowledge Incident",
            ],
        ),
    ];
    for (person, words) in words_of_emails {
        let letters = world.mail.read_by(person);
        for word in words {
            assert!(letters[0].contains(word), "no {word}: {letters:?}");
        }
    }

    let view = format!("https://oneuptime.example.com/dashboard/{PROJECT}/incidents/{incident}");
    for (name, words) in [("0001", GERMAN), ("0002", ENGLISH)] {
        let Words {
            text,
            push,
            headline,
            severity,
            why,
            open,
            tap,
            acknowledge,
            escalate,
        } = words;
        let sms = services.sent(&format!("+1555123{name}"))?;
        assert_eq!(without_ids(&sms["Body"]), format!("{text} {ANSWER}"));
        let phone = services.sent(&format!("ExponentPushToken[{name}]"))?;
        assert_eq!([&phone["title"], &phone["body"]], push);

        let telegram = services.sent(&format!("chat-{name}"))?;
        assert_eq!(
            without_ids(&telegram["text"]),
            format!("🔥 <b>{headline}</b>\n\n📋 <b>#1 — Checkout down</b>\n\n⚠️ {severity}\n\n👤 {why}\n\n🔎 <a href=\"{view}\">{open}</a>\n\n✅ <a href=\"{ANSWER}\">{tap}</a>\n\n⬆️ <a href=\"{ANSWER}\">{escalate}</a>")
        );
        assert_eq!(telegram["parse_mode"], "HTML");
        // Whoever makes a preview opens the links.
        assert_eq!(telegram["disable_web_page_preview"], true);

        let slack = services.sent(&format!("U-{name}"))?;
        assert_eq!(
            said(&slack),
            format!("🚨 {headline}\n\n📋 #1 — Checkout down\n\n⚠️ {severity}\n\n👤 {why}\n\n🔎 {open}\n\n✅ {acknowledge}\n\n⬆️ {escalate}")
        );
        let (_, severity) = severity.split_once(": ").ok_or("no severity")?;
        assert_eq!(
            slack["text"],
            format!("🚨 {headline}: #1 ({severity}) — Checkout down")
        );
    }

    // The company's app reads the words of a push in English, whatever language the person does.
    for person in ["bob", "cat"] {
        let page = services.sent(&format!("{person}@example.com"))?;
        assert_eq!(
            [&page["title"], &page["message"]],
            [
                "New Incident #1: Checkout down",
                "A new incident has been created: #1 (Checkout down) in Acme. Click to view details.",
            ]
        );
        assert_eq!(
            page["record"],
            json!({
                "id": incident, "number": "#1", "title": "Checkout down", "description": "",
                "severity": "Critical Incident", "state": "Identified", "url": view,
            })
        );
        let sent_at = page["sentAt"].as_str().unwrap_or_default();
        assert!(sent_at.len() == 24 && sent_at.ends_with('Z'), "{sent_at}");
    }

    // The Dashboard knows these lines and says them in the reader's language.
    let mut lines: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT DISTINCT "status", "statusMessage" FROM "UserOnCallLogTimeline"
           WHERE "userEmailId" IS NULL AND "userSmsId" IS NULL
             AND "customNotificationChannelId" IS NULL"#,
    )
    .fetch_all(&world.pool)
    .await?;
    lines.sort();
    let sent = |line: &str| ("Sent".to_string(), line.to_string());
    assert_eq!(
        lines,
        [
            sent("Message ID: 7"),
            sent("Message sent on Slack."),
            sent("Push notification sent successfully"),
        ]
    );
    let of_the_project: Vec<String> =
        sqlx::query_scalar(r#"SELECT DISTINCT "statusMessage" FROM "WorkspaceNotificationLog""#)
            .fetch_all(&world.pool)
            .await?;
    assert_eq!(of_the_project, ["Direct message sent on Slack."]);
    Ok(())
}

/// The email names all that the record's "Affected Resources" card does, and what an episode's
/// incidents affect; it says so when there is nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_email_names_what_is_affected_and_shows_what_was_written_formatted() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let mut policies = Vec::new();
    for (name, person) in [("Bob's", BOB), ("Cat's", CAT), ("Dan's", DAN)] {
        policies.push(world.policy(name, &[(&[person], 30)]).await?);
    }
    let status = json!({
        "projectId": PROJECT, "name": "Operational", "slug": "operational", "color": "#16a34a",
        "priority": 1, "isOperationalState": true,
    });
    let status = written(&world.pool, "MonitorStatus", status).await?;
    let monitor = json!({
        "projectId": PROJECT, "name": "Checkout API", "slug": "checkout-api",
        "monitorType": "Manual", "currentMonitorStatusId": status,
    });
    let monitor = written(&world.pool, "Monitor", monitor).await?;
    let host = json!({
        "projectId": PROJECT, "name": "web-1", "slug": "web-1", "hostIdentifier": "web-1",
    });
    let host = written(&world.pool, "Host", host).await?;

    let incident = json!({
        "projectId": PROJECT,
        "title": "Checkout down",
        "description": "**Card payments** fail.",
        "rootCause": "The *payments-db* disk is full.",
        "incidentSeverityId": Kind::Incident.severity(Severity::Critical),
        "monitors": [{ "_id": monitor }],
        "hosts": [{ "_id": host }],
        "onCallDutyPolicies": policies_json(&policies[..1]),
    });
    let incident = world.create_row("Incident", incident).await?;
    let episode = world
        .open(Kind::IncidentEpisode, Severity::Critical, &[])
        .await?;
    let member = json!({
        "projectId": PROJECT, "incidentEpisodeId": episode, "incidentId": incident,
    });
    world.create_row("IncidentEpisodeMember", member).await?;
    world
        .start_policy(
            Kind::IncidentEpisode,
            episode,
            policies[1],
            &InteractionProps::root(),
        )
        .await?;
    let alert = world
        .open(Kind::Alert, Severity::Low, &policies[2..])
        .await?;
    world.wait_for_people(Kind::Incident, incident, 1).await?;
    world
        .wait_for_people(Kind::IncidentEpisode, episode, 1)
        .await?;
    world.wait_for_people(Kind::Alert, alert, 1).await?;

    let of_the_incident = format!("/dashboard/{PROJECT}/incidents/{incident}\"");
    let shown = [
        (
            "bob",
            vec![
                "Checkout API, web-1",
                "<strong>Card payments</strong> fail.",
                "The <em>payments-db</em> disk is full.",
            ],
        ),
        (
            "cat",
            vec![
                "Checkout API, web-1",
                "Monitor: Checkout API",
                &of_the_incident,
                "No root cause identified for this incident episode",
            ],
        ),
        (
            "dan",
            vec![
                "No resources identified",
                "No root cause identified for this alert",
            ],
        ),
    ];
    for (person, shown) in shown {
        let letters = world.mail.read_by(person);
        assert_eq!(letters.len(), 1, "{person}: {letters:?}");
        for text in shown {
            assert!(
                letters[0].contains(text),
                "{person} has no {text}: {letters:?}"
            );
        }
    }
    Ok(())
}

/// A rule of the project pages Bob to keep him informed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_observer_is_told_that_others_respond() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = world.policy("Keep informed", &[(&[BOB], 30)]).await?;
    for (kind, record_name) in [
        (Kind::Incident, "Incident"),
        (Kind::Alert, "Alert"),
        (Kind::IncidentEpisode, "Incident Episode"),
        (Kind::AlertEpisode, "Alert Episode"),
    ] {
        let rule = world
            .on_call_rule(
                kind,
                "Keep informed",
                "Right Away",
                Severity::Critical,
                &[policy],
            )
            .await?;
        let table = kind.table();
        let as_observers = format!(
            r#"UPDATE "{table}OnCallRule" SET "pageAs" = 'Observers' WHERE "_id" = '{rule}'"#
        );
        run_sql(&world.pool, as_observers).await?;
        let record = world.open(kind, Severity::Critical, &[]).await?;
        world.wait_for_people(kind, record, 1).await?;

        let (_, subject) = world.mail.sent().pop().ok_or("no email")?;
        assert_eq!(
            subject,
            format!("FYI (observer): {record_name} #1 - Checkout down")
        );
        let letter = world.mail.read_by("bob").pop().ok_or("no email")?;
        let noun = record_name.to_lowercase();
        for text in [
            format!("the people responding stay on this {noun}."),
            format!("It does not acknowledge the {noun}."),
            "I&#x27;ve seen it".to_string(),
        ] {
            assert!(letter.contains(&text), "no {text}: {letter}");
        }
    }
    Ok(())
}

/// Dan starts a policy about an incident (Execute On-Call Policy).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_of_a_policy_that_somebody_started_says_who_and_which() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = world.policy("Database escalation", &[(&[BOB], 30)]).await?;
    let incident = world.open(Kind::Incident, Severity::Critical, &[]).await?;
    world
        .start_policy(Kind::Incident, incident, policy, &signed_in(DAN))
        .await?;
    world.wait_for_people(Kind::Incident, incident, 1).await?;
    let started = "Dan Rather started Database escalation for Incident #1";
    assert_eq!(
        world.mail.sent(),
        [(
            "bob".to_string(),
            format!("ACTION REQUIRED: {started} - Checkout down")
        )]
    );
    let letters = world.mail.read_by("bob");
    let why = "You&#x27;re getting this because you&#x27;re on level 1 of Database escalation.";
    assert!(
        letters[0].contains(&format!("{started} in the project Acme. {why}")),
        "{letters:?}"
    );
    Ok(())
}

/// A page about an incident that was raised in severity, is paged at a later level hours later,
/// or was reopened says what is so and since when it is open instead of calling it new; a page
/// about a brand-new incident keeps its words (#20883).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_about_an_old_raised_or_reopened_record_does_not_call_it_new() -> TestResult {
    let mut world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let services = Services::stand_in(&mut world).await?;
    run_sql(
        &world.pool,
        format!(r#"UPDATE "User" SET "language" = 'de' WHERE "_id" = '{BOB}';"#),
    )
    .await?;
    reached_everywhere(&world, BOB, "1001", services.app).await?;
    reached_everywhere(&world, CAT, "1002", services.app).await?;

    // 1. An old Low incident raised to Critical: pages say it now has severity Critical and
    // since when it has been open, on every channel and in the reader's language.
    let raised_policy = world.policy("Raised", &[(&[BOB, CAT], 30)]).await?;
    world
        .on_call_rule(
            Kind::Incident,
            "On Critical",
            "Right Away",
            Severity::Critical,
            &[raised_policy],
        )
        .await?;
    let raised = world.open(Kind::Incident, Severity::Low, &[]).await?;
    run_sql(
        &world.pool,
        format!(
            r#"UPDATE "Incident"
               SET "createdAt" = NOW() - interval '3 hours',
                   "declaredAt" = NOW() - interval '3 hours'
               WHERE "_id" = '{raised}'"#
        ),
    )
    .await?;
    world
        .change(
            "Incident",
            raised,
            json!({ "incidentSeverityId": Kind::Incident.severity(Severity::Critical) }),
        )
        .await?;
    world.wait_for_people(Kind::Incident, raised, 2).await?;
    world.person_page_job(5).await?;

    let mut subjects = world.mail.sent();
    subjects.sort();
    assert_eq!(
        subjects,
        [
            (
                "bob".to_string(),
                "HANDLUNG ERFORDERLICH: Vorfall #1 hat jetzt den Schweregrad Critical - Checkout down"
                    .to_string(),
            ),
            (
                "cat".to_string(),
                "ACTION REQUIRED: Incident #1 now has severity Critical - Checkout down".to_string(),
            ),
        ]
    );
    let cat_mail = world.mail.read_by("cat").pop().ok_or("no cat email")?;
    assert!(cat_mail.contains("Open Since"), "{cat_mail}");
    assert!(
        cat_mail.contains("Incident #1 now has severity Critical. Open since "),
        "{cat_mail}"
    );
    assert!(!cat_mail.contains("has been created"), "{cat_mail}");

    let bob_mail = world.mail.read_by("bob").pop().ok_or("no bob email")?;
    assert!(bob_mail.contains("Offen seit"), "{bob_mail}");
    assert!(
        bob_mail.contains("Vorfall #1 hat jetzt den Schweregrad Critical. Offen seit "),
        "{bob_mail}"
    );
    assert!(!bob_mail.contains("Neuer Vorfall"), "{bob_mail}");

    for (name, news, since, forbidden) in [
        (
            "1001",
            "Vorfall #1 hat jetzt den Schweregrad Critical",
            "Offen seit ",
            "Neuer Vorfall",
        ),
        (
            "1002",
            "Incident #1 now has severity Critical",
            "Open since ",
            "New Incident",
        ),
    ] {
        let phone = services.sent(&format!("ExponentPushToken[{name}]"))?;
        assert_eq!(phone["title"], format!("{news}: Checkout down"));
        assert!(
            phone["body"].as_str().unwrap_or_default().contains(since),
            "{phone}"
        );
        assert!(
            !phone["body"]
                .as_str()
                .unwrap_or_default()
                .contains(forbidden),
            "{phone}"
        );
        let slack = services.sent(&format!("U-{name}"))?;
        let slack_body = said(&slack);
        assert!(slack_body.contains(news), "{slack_body}");
        assert!(slack_body.contains(&format!("🕒 {since}")), "{slack_body}");
        let telegram = services.sent(&format!("chat-{name}"))?;
        let tg_body = telegram["text"].as_str().unwrap_or_default();
        assert!(tg_body.contains(news), "{tg_body}");
        assert!(tg_body.contains(&format!("🕒 {since}")), "{tg_body}");
    }
    let custom = services.sent("cat@example.com")?;
    assert_eq!(
        custom["title"],
        "Incident #1 now has severity Critical: Checkout down"
    );
    assert!(
        custom["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Open since "),
        "{custom}"
    );

    // 2. Brand-new incident keeps its words (no Open Since row); once hours old, its second level
    // says it is still not resolved and since when.
    world.mail.empty();
    let ladder = world.policy("Ladder", &[(&[BOB], 5), (&[CAT], 5)]).await?;
    let inc2 = world.open(Kind::Incident, Severity::Low, &[ladder]).await?;
    world.wait_for_people(Kind::Incident, inc2, 1).await?;
    let fresh_subjects = world.mail.sent();
    assert_eq!(
        fresh_subjects,
        [(
            "bob".to_string(),
            "HANDLUNG ERFORDERLICH: Vorfall #2 erstellt - Checkout down".to_string(),
        )]
    );
    let fresh_bob = world
        .mail
        .read_by("bob")
        .pop()
        .ok_or("no fresh bob email")?;
    assert!(!fresh_bob.contains("Offen seit"), "{fresh_bob}");

    world.mail.empty();
    let created = Kind::Incident.state(State::Created);
    run_sql(
        &world.pool,
        format!(
            r#"UPDATE "Incident"
               SET "createdAt" = NOW() - interval '3 hours',
                   "declaredAt" = NOW() - interval '3 hours'
               WHERE "_id" = '{inc2}'"#
        ),
    )
    .await?;
    run_sql(
        &world.pool,
        format!(
            r#"UPDATE "IncidentStateTimeline"
               SET "startsAt" = NOW() - interval '3 hours'
               WHERE "incidentId" = '{inc2}' AND "incidentStateId" = '{created}'"#
        ),
    )
    .await?;
    world.run_job(5).await?;
    world.wait_for_people(Kind::Incident, inc2, 2).await?;
    assert_eq!(
        world.mail.sent(),
        [(
            "cat".to_string(),
            "ACTION REQUIRED: Incident #2 still not resolved - Checkout down".to_string(),
        )]
    );
    let level2_cat = world.mail.read_by("cat").pop().ok_or("no level2 email")?;
    assert!(level2_cat.contains("Open Since"), "{level2_cat}");
    assert!(
        level2_cat.contains("Incident #2 in Acme is still not resolved. Open since "),
        "{level2_cat}"
    );
    assert!(!level2_cat.contains("has been created"), "{level2_cat}");

    // 3. Reopened after being resolved: a policy run started for it says it was reopened.
    world.mail.empty();
    let root = InteractionProps::root();
    world
        .move_to(Kind::Incident, inc2, State::Resolved, &root)
        .await?;
    let resolved = Kind::Incident.state(State::Resolved);
    run_sql(
        &world.pool,
        format!(
            r#"UPDATE "IncidentStateTimeline"
               SET "startsAt" = NOW() - interval '1 hour'
               WHERE "incidentId" = '{inc2}' AND "incidentStateId" = '{resolved}'"#
        ),
    )
    .await?;
    let reopen_id = Uuid::new_v4();
    run_sql(
        &world.pool,
        format!(
            r#"UPDATE "IncidentStateTimeline"
               SET "endsAt" = NOW()
               WHERE "incidentId" = '{inc2}' AND "incidentStateId" = '{resolved}'"#
        ),
    )
    .await?;
    run_sql(
        &world.pool,
        format!(
            r#"INSERT INTO "IncidentStateTimeline" (
                   "_id", "version", "projectId", "incidentId", "incidentStateId",
                   "startsAt", "shouldStatusPageSubscribersBeNotified", "isOwnerNotified",
                   "subscriberNotificationStatus"
               ) VALUES ('{reopen_id}', 1, '{PROJECT}', '{inc2}', '{created}', NOW(), FALSE, TRUE, 'Success')"#
        ),
    )
    .await?;
    run_sql(
        &world.pool,
        format!(
            r#"UPDATE "Incident"
               SET "currentIncidentStateId" = '{created}'
               WHERE "_id" = '{inc2}'"#
        ),
    )
    .await?;
    let after_reopen = world.policy("After reopen", &[(&[DAN], 30)]).await?;
    world
        .start_policy(Kind::Incident, inc2, after_reopen, &root)
        .await?;
    world.wait_for_people(Kind::Incident, inc2, 3).await?;
    assert_eq!(
        world.mail.sent(),
        [(
            "dan".to_string(),
            "ACTION REQUIRED: Incident #2 was reopened - Checkout down".to_string(),
        )]
    );
    let reopened_dan = world.mail.read_by("dan").pop().ok_or("no reopened email")?;
    assert!(reopened_dan.contains("Open Since"), "{reopened_dan}");
    assert!(
        reopened_dan.contains("Incident #2 was reopened. Open since "),
        "{reopened_dan}"
    );
    assert!(!reopened_dan.contains("has been created"), "{reopened_dan}");
    Ok(())
}
