//! While an installation is updated, a server of an older release has this one send its messages.
//! They go out as this server's own do, a page among them can be answered, and the older server
//! is told why one did not go out.
//!
//! What it posts stands here as that release's services post it.

use crate::blocked_project_pages_pg::written;
use crate::on_call_world::{
    run_sql, Kind, OnCallWorld, Severity, State, TestResult, BOB, PROJECT, SECRET,
};
use crate::page_calls_pg::{speak_with, Heard, JOANNA, PAUSE, VICKI};
use axum::body::{to_bytes, Body, Bytes};
use axum::extract::State as Shared;
use axum::http::{HeaderMap, Request, StatusCode, Uri};
use axum::{Json, Router};
use ou_domain_incidents::build_router;
use ou_domain_incidents::live_notifications::{older_servers, LiveNotificationDispatcher};
use ou_domain_incidents::pg::{PgTwilioAccounts, ServerTwilioEnvironment};
use ou_domain_incidents::twilio::{expected_twilio_signature, TWILIO_SIGNATURE_HEADER};
use ou_http_kit::sign_oneuptime_webhook;
use ou_http_kit::testing::{https_server, TestCa};
use ou_notifications::messaging_push::{TelegramClient, WhatsAppClient};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt as _;
use uuid::Uuid;

const PHONE: &str = "+15551230001";
/// The number of the server's account, which `speak_with` saves.
const SERVERS_NUMBER: &str = "+15550007777";
const PAGES_NUMBER: &str = "+15550008888";
const SITE: &str = "https://oneuptime.example.com";

/// A request that a provider or the receiver of a webhook took.
#[derive(Debug)]
struct Taken {
    path: String,
    headers: HeaderMap,
    body: Bytes,
}

impl Taken {
    /// What it says, a form too. Left out is where Twilio is to report, which holds a random
    /// token.
    fn said(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| {
            url::form_urlencoded::parse(&self.body)
                .into_owned()
                .filter(|(name, _)| name != "StatusCallback")
                .collect()
        })
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }
}

/// Stands in for Twilio, Meta, Telegram and the receivers of webhooks.
#[derive(Debug, Clone)]
struct Outside {
    address: String,
    taken: Arc<Mutex<Vec<Taken>>>,
    answer: Arc<Mutex<(StatusCode, Value)>>,
}

async fn take(
    Shared(outside): Shared<Outside>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, [(&'static str, &'static str); 1], Json<Value>) {
    let path = uri.to_string();
    outside.taken.lock().push(Taken {
        path,
        headers,
        body,
    });
    let (status, said) = outside.answer.lock().clone();
    // Whoever tries again need not wait.
    (status, [("retry-after", "0")], Json(said))
}

impl Outside {
    /// Has `w` send its messages to it, through the server's accounts.
    async fn of(w: &mut OnCallWorld) -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", listener.local_addr()?);
        let took_it = json!({
            "sid": "SM1", "messages": [{ "id": "wamid.1" }],
            "ok": true, "result": { "message_id": 7 },
        });
        let outside = Self {
            address: address.clone(),
            taken: Arc::default(),
            answer: Arc::new(Mutex::new((StatusCode::OK, took_it))),
        };
        let app = Router::new().fallback(take).with_state(outside.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let live = LiveNotificationDispatcher::clone(&w.live)
            .with_twilio_base_url(address.clone())
            .with_whatsapp_client(WhatsAppClient::new(address.clone()))
            .with_telegram_client(TelegramClient::new(address));
        w.live = Arc::new(live);
        speak_with(w, None).await?;
        let settings = r#"UPDATE "GlobalConfig" SET "metaWhatsAppAccessToken" = 'token',
                "metaWhatsAppPhoneNumberId" = '1', "telegramBotToken" = 'token';
            UPDATE "Project" SET "enableSmsNotifications" = true, "enableCallNotifications" = true,
                "enableWhatsAppNotifications" = true, "enableTelegramNotifications" = true"#;
        run_sql(&w.pool, settings.to_string()).await?;
        Ok(outside)
    }

    /// What it took since the last look.
    fn took(&self) -> Vec<Taken> {
        std::mem::take(&mut *self.taken.lock())
    }

    /// The same, when that is one message.
    fn took_one(&self) -> TestResult<Taken> {
        let mut taken = self.took();
        match (taken.pop(), taken.is_empty()) {
            (Some(message), true) => Ok(message),
            (last, _) => Err(format!("not one message: {taken:?}, {last:?}").into()),
        }
    }
}

/// The fields of `about` and of `message`.
fn both(mut about: Value, message: Value) -> Value {
    if let (Some(all), Value::Object(message)) = (about.as_object_mut(), message) {
        all.extend(message);
    }
    about
}

/// What an older server is answered that posts `message`.
async fn hand_over(
    w: &OnCallWorld,
    route: &str,
    message: &Value,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::post(format!("/api/notification/{route}"))
        .header("content-type", "application/json")
        .body(Body::from(message.to_string()))?;
    let router = older_servers::router(Arc::clone(&w.live));
    let answer = router.oneshot(request).await?;
    let status = answer.status();
    let said = to_bytes(answer.into_body(), usize::MAX).await?;
    Ok((status, serde_json::from_slice(&said)?))
}

/// The answer to a message that went out.
fn went_out() -> (StatusCode, Value) {
    (StatusCode::OK, json!({}))
}

/// A notification of a page of Bob's, about an incident called "Checkout down", which an older
/// server is about to send.
struct Page {
    incident: Uuid,
    policy: Uuid,
    level: Uuid,
    line: Uuid,
    notification: Uuid,
}

impl Page {
    async fn of_bob(w: &OnCallWorld) -> TestResult<Self> {
        let policy = w.policy("Primary", &[(&[BOB], 30)]).await?;
        let incident = w
            .open(Kind::Incident, Severity::Critical, &[policy])
            .await?;
        w.wait_for_people(Kind::Incident, incident, 1).await?;
        w.settle().await;
        let notification = w.notification_of(Kind::Incident, incident, BOB).await?;
        let (level, line) = sqlx::query_as(
            r#"SELECT "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogTimelineId"
               FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
        )
        .bind(notification)
        .fetch_one(&w.pool)
        .await?;
        Ok(Self {
            incident,
            policy,
            level,
            line,
            notification,
        })
    }

    /// `message`, sent for this page.
    fn posted(&self, message: Value) -> Value {
        let about = json!({
            "projectId": PROJECT, "incidentId": self.incident, "userId": BOB,
            "userOnCallLogTimelineId": self.notification, "onCallPolicyId": self.policy,
            "onCallPolicyEscalationRuleId": self.level,
            "onCallDutyPolicyExecutionLogTimelineId": self.line,
        });
        both(about, message)
    }

    /// Writes on the page's line what the older server writes before it posts the message.
    async fn is_being_sent(&self, w: &OnCallWorld) -> TestResult {
        let id = self.notification;
        let sql = format!(
            r#"UPDATE "UserOnCallLogTimeline" SET "status" = 'Sending', "statusMessage" = 'Sending.'
               WHERE "_id" = '{id}'"#
        );
        run_sql(&w.pool, sql).await
    }

    /// How the page's line stands, and what it says.
    async fn stands(&self, w: &OnCallWorld) -> TestResult<(String, String)> {
        let line =
            r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#;
        let line = sqlx::query_as(line).bind(self.notification);
        Ok(line.fetch_one(&w.pool).await?)
    }

    /// How the messages that `log` holds about this page to Bob stand.
    async fn logged(&self, w: &OnCallWorld, log: &str) -> TestResult<Vec<String>> {
        let messages = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "status" FROM "{log}"
               WHERE "projectId" = $1 AND "incidentId" = $2 AND "userId" = $3
                 AND "onCallDutyPolicyId" = $4 AND "onCallDutyPolicyEscalationRuleId" = $5"#
        )));
        let messages = messages
            .bind(PROJECT)
            .bind(self.incident)
            .bind(BOB)
            .bind(self.policy)
            .bind(self.level);
        Ok(messages.fetch_all(&w.pool).await?)
    }
}

/// By text message, WhatsApp, Telegram and webhook: once each, and its log and the page's own
/// line say so.
#[tokio::test]
async fn a_page_that_an_older_server_hands_over_goes_out() -> TestResult {
    let mut w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let outside = Outside::of(&mut w).await?;
    let page = Page::of_bob(&w).await?;
    let link = format!("{SITE}/l/4d5e6f");
    let record = format!("{SITE}/dashboard/{PROJECT}/incidents/{}", page.incident);
    let text = format!("Critical incident #1 in Acme: Checkout down. Acknowledge: {link}");
    let html = format!(r#"<b>#1</b> Checkout down <a href="{link}">Acknowledge</a>"#);
    let named =
        |name: &str, text: &str| json!({ "type": "text", "parameter_name": name, "text": text });
    let payload = json!({
        "eventType": "on-call.incident.created", "timestamp": "2026-12-27T08:00:00.000Z",
        "projectId": PROJECT, "userId": BOB,
        "incident": { "id": page.incident, "title": "Checkout down", "severity": "Critical" },
    });
    for (route, message, path, says, log, is_logged, line) in [
        (
            "sms/send",
            json!({ "to": PHONE, "message": text }),
            "/2010-04-01/Accounts/AC1/Messages.json",
            json!({ "To": PHONE, "From": SERVERS_NUMBER, "Body": text }),
            "SmsLog",
            // Twilio will say how it ended.
            "Sending",
            "Message ID: SM1",
        ),
        (
            "whatsapp/send",
            json!({
                "to": PHONE, "body": "A new incident", "templateKey": "oneuptime_created_incident",
                "templateVariables": {
                    "project_name": "Acme", "incident_title": "Checkout down",
                    "acknowledge_url": link, "incident_number": "1", "incident_link": record,
                },
                "templateLanguageCode": "en",
            }),
            "/v23.0/1/messages",
            json!({
                "messaging_product": "whatsapp", "recipient_type": "individual", "to": PHONE,
                "type": "template",
                "template": {
                    "name": "oneuptime_created_incident", "language": { "code": "en" },
                    "components": [{
                        "type": "body",
                        "parameters": [
                            named("incident_number", "1"),
                            named("incident_title", "Checkout down"),
                            named("project_name", "Acme"),
                            named("acknowledge_url", &link),
                            named("incident_link", &record),
                        ],
                    }],
                },
            }),
            "WhatsAppLog",
            "Sent",
            "Message ID: wamid.1",
        ),
        (
            "telegram/send",
            json!({ "to": "42", "body": html, "parseMode": "HTML", "disableWebPagePreview": true }),
            "/bottoken/sendMessage",
            json!({
                "chat_id": "42", "text": html, "parse_mode": "HTML",
                "disable_web_page_preview": true,
            }),
            "TelegramLog",
            "Sent",
            "Message ID: 7",
        ),
        (
            "webhook/send",
            json!({
                "url": format!("{}/hooks?for=bob", outside.address),
                "eventType": "on-call.incident.created", "payload": payload, "secret": "whsec",
            }),
            "/hooks?for=bob",
            payload.clone(),
            "WebhookLog",
            "Success",
            "Webhook delivered successfully (HTTP 200).",
        ),
    ] {
        page.is_being_sent(&w).await?;
        let answered = hand_over(&w, route, &page.posted(message)).await?;
        assert_eq!(answered, went_out(), "{route}");
        let taken = outside.took_one()?;
        assert_eq!((&*taken.path, taken.said()), (path, says), "{route}");
        if route == "webhook/send" {
            let signed = sign_oneuptime_webhook("whsec", &taken.body);
            assert_eq!(taken.header("x-oneuptime-signature"), Some(&*signed));
            let event = taken.header("x-oneuptime-event");
            assert_eq!(event, Some("on-call.incident.created"));
        }
        assert_eq!(page.logged(&w, log).await?, [is_logged], "{route}");
        let stands = page.stands(&w).await?;
        assert_eq!(stands, ("Sent".to_string(), line.to_string()), "{route}");
    }
    Ok(())
}

/// The question at the end of a page's call, as the older release posts it.
fn asks(question: &str, no_key: &str, acknowledged: &str, wrong_key: &str) -> Value {
    json!({
        "introMessage": question, "numDigits": 1, "timeoutInSeconds": 10,
        "noInputMessage": no_key,
        "onInputCallRequest": {
            "1": { "sayMessage": acknowledged }, "default": { "sayMessage": wrong_key },
        },
        "responseUrl": {
            "_type": "URL",
            "value": format!("{SITE}/api/user-notification-log-timeline/call/gather-input/1"),
        },
    })
}

/// The script of the one call that Twilio was asked for since the last look.
fn script_of_the_call(outside: &Outside) -> TestResult<String> {
    let call = outside.took_one()?;
    assert_eq!(call.path, "/2010-04-01/Accounts/AC1/Calls.json");
    let form = call.said();
    assert_eq!(form["To"], PHONE);
    Ok(form["Twiml"]
        .as_str()
        .ok_or("Twilio is told nothing")?
        .into())
}

/// What the call says to whoever pressed `key` on it, as Twilio reports it.
async fn pressed(w: &OnCallWorld, script: &str, key: &str) -> TestResult<Heard> {
    let (_, rest) = script
        .split_once(r#"action=""#)
        .ok_or("nobody takes the keys")?;
    let (address, _) = rest.split_once('"').ok_or("an address without end")?;
    let address = address.replace("&amp;", "&");
    let path = address
        .strip_prefix(&format!("{SITE}/api"))
        .ok_or("another server takes the keys")?;
    let form = [("AccountSid", "AC1"), ("Digits", key)]
        .map(|(name, value)| (name.to_string(), value.to_string()));
    let signature = expected_twilio_signature("token", &format!("{SITE}{path}"), &form);
    let form = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&form)
        .finish();
    let request = Request::post(path)
        .header("host", "oneuptime.example.com")
        .header("x-forwarded-proto", "https")
        .header("content-type", "application/x-www-form-urlencoded")
        .header(TWILIO_SIGNATURE_HEADER, signature)
        .body(Body::from(form))?;
    let state = w.state();
    let environment = ServerTwilioEnvironment::default();
    let accounts = PgTwilioAccounts::new(w.pool.clone(), SECRET, None, environment);
    state.set_twilio_accounts(Arc::new(accounts));
    let answer = build_router(state).oneshot(request).await?;
    let said = to_bytes(answer.into_body(), usize::MAX).await?;
    Heard::from_script(std::str::from_utf8(&said)?)
}

/// Bob hears the page in his language where the voice of the account speaks it, and in English
/// where it does not. The key he presses is brought to this server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_an_older_server_calls_about_is_answered_by_a_key() -> TestResult {
    let mut w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let outside = Outside::of(&mut w).await?;
    let page = Page::of_bob(&w).await?;
    let english = json!([
        { "sayMessage": "This is a call from Acme." },
        {
            "sayMessage": "A new Critical incident has been created: #1.", "recordNumber": "#1",
            "repeated": true,
        },
        { "sayMessage": "Checkout down", "afterPrompt": true, "repeated": true },
        { "sayMessage": "Grace says: please look.", "afterPrompt": true },
        asks(
            "Press 1 to acknowledge, or 2 to escalate.",
            "You did not press a key. Good bye.",
            "You have acknowledged this incident. Good bye",
            "That key does nothing. Good bye.",
        ),
    ]);
    let german = json!([
        { "sayMessage": "Dies ist ein Anruf von Acme." },
        { "sayMessage": "Ein neuer Vorfall wurde erstellt.", "repeated": true },
        { "sayMessage": "Kritischer Vorfall #1.", "recordNumber": "#1", "repeated": true },
        { "sayMessage": "Checkout down", "afterPrompt": true, "repeated": true },
        { "sayMessage": "Grace sagt: bitte ansehen.", "afterPrompt": true },
        asks(
            "Drücken Sie 1, um zu bestätigen, oder 2, um zu eskalieren.",
            "Sie haben keine Taste gedrückt. Auf Wiederhören.",
            "Sie haben diesen Vorfall bestätigt. Auf Wiederhören",
            "Diese Taste hat keine Funktion. Auf Wiederhören.",
        ),
    ]);
    let call = page.posted(json!({ "callRequest": {
        "to": { "_type": "Phone", "value": PHONE },
        "data": english,
        "inLanguage": { "language": "de", "data": german },
    }}));
    let in_english = [
        "This is a call from Acme.",
        "A new Critical incident has been created: number 1.",
        "Press 1 to acknowledge, or 2 to escalate.",
        "Checkout down",
        "Grace says: please look.",
        PAUSE,
        "A new Critical incident has been created: number 1.",
        "Checkout down",
        "Press 1 to acknowledge, or 2 to escalate.",
        "You did not press a key. Good bye.",
    ];
    let in_german = [
        "Dies ist ein Anruf von Acme.",
        "Ein neuer Vorfall wurde erstellt.",
        "Kritischer Vorfall Nummer 1.",
        "Drücken Sie 1, um zu bestätigen, oder 2, um zu eskalieren.",
        "Checkout down",
        "Grace sagt: bitte ansehen.",
        PAUSE,
        "Ein neuer Vorfall wurde erstellt.",
        "Kritischer Vorfall Nummer 1.",
        "Checkout down",
        "Drücken Sie 1, um zu bestätigen, oder 2, um zu eskalieren.",
        "Sie haben keine Taste gedrückt. Auf Wiederhören.",
    ];
    let mut script = String::new();
    for (voice, heard) in [
        (None, Heard::by(None, &in_english)),
        (Some(JOANNA), Heard::by(Some(VICKI), &in_german)),
    ] {
        speak_with(&w, voice).await?;
        page.is_being_sent(&w).await?;
        let handed_over = hand_over(&w, "call/make-call", &call).await?;
        assert_eq!(handed_over, went_out());
        script = script_of_the_call(&outside)?;
        assert_eq!(Heard::from_script(&script)?, heard);
        assert_eq!(page.stands(&w).await?.0, "Sent");
    }
    assert_eq!(page.logged(&w, "CallLog").await?, ["Calling", "Calling"]);

    let thanks = ["Sie haben diesen Vorfall bestätigt. Auf Wiederhören"];
    let answered = pressed(&w, &script, "1").await?;
    assert_eq!(answered, Heard::by(Some(VICKI), &thanks));
    let acknowledged = w.moved_by(Kind::Incident, page.incident, State::Acknowledged);
    assert_eq!(acknowledged.await?, [Some(BOB)]);
    Ok(())
}

/// A code goes out by text message and by a call that asks for no key, and no log holds it.
#[tokio::test]
async fn no_log_holds_a_code_that_an_older_server_hands_over() -> TestResult {
    let mut w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let outside = Outside::of(&mut w).await?;
    let secret = json!({ "projectId": PROJECT, "userId": BOB, "isSensitive": true });

    let text = "Your verification code is 482913.";
    let sms = both(secret.clone(), json!({ "to": PHONE, "message": text }));
    assert_eq!(hand_over(&w, "sms/send", &sms).await?, went_out());
    assert_eq!(outside.took_one()?.said()["Body"], text);

    let says_the_code = json!({ "sayMessage": "Your verification code is 4  8  2  9  1  3" });
    let call = both(
        secret,
        json!({ "callRequest": {
            "to": { "_type": "Phone", "value": PHONE },
            "data": [
                { "sayMessage": "This is a call from OneUptime." }, says_the_code, says_the_code,
                { "sayMessage": "Thank you for using OneUptime. Good bye." },
            ],
        }}),
    );
    assert_eq!(hand_over(&w, "call/make-call", &call).await?, went_out());
    let script = script_of_the_call(&outside)?;
    let heard = [
        "This is a call from One Uptime.",
        "Your verification code is 4  8  2  9  1  3",
        "Your verification code is 4  8  2  9  1  3",
        "Thank you for using One Uptime. Good bye.",
    ];
    assert_eq!(Heard::from_script(&script)?, Heard::by(None, &heard));
    assert!(!script.contains("<Gather"), "{script}");

    let logged: Vec<String> = sqlx::query_scalar(
        r#"SELECT "smsText" FROM "SmsLog" UNION ALL SELECT "callData"::text FROM "CallLog""#,
    )
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(logged.len(), 2, "{logged:?}");
    for says in logged {
        assert!(!says.contains("482913") && !says.contains("4  8"), "{says}");
    }
    Ok(())
}

/// A status page texts its subscribers through the account it chose. What is about the page and
/// goes to somebody of the project does not go through that one.
#[tokio::test]
async fn an_older_servers_text_to_a_subscriber_goes_through_the_account_of_the_page() -> TestResult
{
    let mut w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let outside = Outside::of(&mut w).await?;
    let account = json!({
        "projectId": PROJECT, "name": "Status page", "slug": "status-page",
        "providerType": "Twilio", "usedFor": "Calls and SMS",
        "twilioAccountSID": "AC2", "twilioAuthToken": "token-2",
        "twilioPrimaryPhoneNumber": PAGES_NUMBER,
    });
    let account = written(&w.pool, "ProjectCallSMSConfig", account).await?;
    let status_page = |name: &str, account: Option<Uuid>| json!({ "projectId": PROJECT, "name": name, "slug": name, "callSmsConfigId": account });
    let with_its_own = status_page("own", Some(account));
    let with_its_own = written(&w.pool, "StatusPage", with_its_own).await?;
    let without = written(&w.pool, "StatusPage", status_page("none", None)).await?;
    for (page, person, sid, from) in [
        (with_its_own, None, "AC2", PAGES_NUMBER),
        (with_its_own, Some(BOB), "AC1", SERVERS_NUMBER),
        (without, None, "AC1", SERVERS_NUMBER),
    ] {
        let mut sms = json!({
            "to": PHONE, "message": "Checkout is down.", "projectId": PROJECT, "statusPageId": page,
        });
        if let Some(person) = person {
            sms = both(sms, json!({ "userId": person }));
        }
        assert_eq!(hand_over(&w, "sms/send", &sms).await?, went_out());
        let taken = outside.took_one()?;
        assert_eq!(
            taken.path,
            format!("/2010-04-01/Accounts/{sid}/Messages.json")
        );
        assert_eq!(taken.said()["From"], from);
    }
    Ok(())
}

/// The older server posts a message again that was answered with 503, and writes on the page's
/// line why any other one did not go out.
#[tokio::test]
async fn an_older_server_is_told_why_a_message_did_not_go_out() -> TestResult {
    let mut w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let outside = Outside::of(&mut w).await?;
    let page = Page::of_bob(&w).await?;
    let nobody = TcpListener::bind("127.0.0.1:0").await?;
    let nobody_is_at = format!("http://{}/hooks", nobody.local_addr()?);
    drop(nobody);
    let a_webhook = |url: &str| json!({ "url": url, "eventType": "created", "payload": {} });
    let hooks = format!("{}/hooks", outside.address);
    let blocked = json!({ "ok": false, "description": "Forbidden: bot was blocked by the user" });
    let not_sent = |of: &str| format!("Webhook endpoint returned status {of}.");
    for (route, message, answers, times, status, why) in [
        (
            "telegram/send",
            json!({ "to": "42", "body": "Checkout down" }),
            (StatusCode::FORBIDDEN, blocked),
            1,
            StatusCode::BAD_REQUEST,
            "Telegram returned HTTP 403: Forbidden: bot was blocked by the user".to_string(),
        ),
        (
            "webhook/send",
            a_webhook(&hooks),
            (StatusCode::GONE, json!({})),
            1,
            StatusCode::BAD_REQUEST,
            not_sent("410"),
        ),
        (
            "webhook/send",
            a_webhook(&hooks),
            (StatusCode::BAD_GATEWAY, json!({})),
            3,
            StatusCode::SERVICE_UNAVAILABLE,
            not_sent("502 after 3 attempts"),
        ),
        (
            "webhook/send",
            a_webhook("http://169.254.169.254/latest"),
            (StatusCode::OK, json!({})),
            0,
            StatusCode::BAD_REQUEST,
            "Webhook URL points to a private, loopback, or link-local address and is not allowed."
                .to_string(),
        ),
        (
            "webhook/send",
            a_webhook("not an address"),
            (StatusCode::OK, json!({})),
            0,
            StatusCode::BAD_REQUEST,
            "Webhook URL is not a valid URL. Use the full address, such as https://example.com."
                .to_string(),
        ),
    ] {
        *outside.answer.lock() = answers;
        page.is_being_sent(&w).await?;
        let answered = hand_over(&w, route, &page.posted(message)).await?;
        assert_eq!(answered, (status, json!({ "message": why })), "{route}");
        assert_eq!(outside.took().len(), times, "{why}");
        let stands = if status == StatusCode::BAD_REQUEST {
            ("Error", &*why)
        } else {
            ("Sending", "Sending.")
        };
        let (is, says) = page.stands(&w).await?;
        assert_eq!((&*is, &*says), stands, "{why}");
    }

    // Nobody answers there, now or later.
    let unanswered = page.posted(a_webhook(&nobody_is_at));
    let (status, _) = hand_over(&w, "webhook/send", &unanswered).await?;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);

    // Not sent to anybody: Meta takes only a template it approved, a channel may be off, and what
    // cannot be read may be anything.
    let off = r#"UPDATE "Project" SET "enableSmsNotifications" = false"#;
    run_sql(&w.pool, off.to_string()).await?;
    for (route, message, why) in [
        (
            "whatsapp/send",
            json!({ "to": PHONE, "body": "Checkout down" }),
            "The WhatsApp message was not sent because a template key is required",
        ),
        (
            "sms/send",
            json!({ "to": PHONE, "message": "Checkout down" }),
            "SMS is off in this project.",
        ),
        (
            "sms/send",
            json!({ "to": PHONE }),
            "missing field `message`",
        ),
        ("call/make-call", json!({}), "missing field `callRequest`"),
    ] {
        let (status, answer) = hand_over(&w, route, &page.posted(message)).await?;
        let says = answer["message"].as_str().unwrap_or_default();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{route}: {says}");
        assert!(says.contains(why), "{route}: {says}");
    }
    assert!(outside.took().is_empty());
    Ok(())
}

/// A provider that refuses a message may say why at length: the log keeps as much of it as it
/// has room for (#20949).
#[tokio::test]
async fn a_long_refusal_of_an_older_servers_message_is_logged() -> TestResult {
    let mut w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let outside = Outside::of(&mut w).await?;
    let page = Page::of_bob(&w).await?;
    let at_length = "Add the recipient to the list and try again. ".repeat(20);
    let of_meta = json!({ "error": {
        "message": format!("(#131030) Recipient phone number not in allowed list. {at_length}"),
        "code": 131030,
    }});
    let of_telegram = json!({
        "ok": false, "description": format!("Bad Request: chat not found. {at_length}"),
    });
    for (route, message, refusal, log, says) in [
        (
            "whatsapp/send",
            json!({ "to": PHONE, "templateKey": "oneuptime_created_incident" }),
            of_meta,
            "WhatsAppLog",
            "Recipient phone number not in allowed list",
        ),
        (
            "telegram/send",
            json!({ "to": "42", "body": "Checkout down" }),
            of_telegram,
            "TelegramLog",
            "Bad Request: chat not found.",
        ),
    ] {
        *outside.answer.lock() = (StatusCode::BAD_REQUEST, refusal);
        page.is_being_sent(&w).await?;
        let (status, _) = hand_over(&w, route, &page.posted(message)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{route}");
        assert_eq!(page.logged(&w, log).await?, ["Error"], "{route}");
        let why = sqlx::AssertSqlSafe(format!(r#"SELECT "statusMessage" FROM "{log}""#));
        let why: String = sqlx::query_scalar(why).fetch_one(&w.pool).await?;
        assert!(why.contains(says) && why.ends_with('…'), "{why}");
        assert_eq!(page.stands(&w).await?, ("Error".to_string(), why));
    }
    Ok(())
}

/// The certificate of a webhook's receiver is checked as the older server asks: like every
/// request's, by a CA of its own, or not at all. The log keeps no more of the address than its
/// host.
#[tokio::test]
async fn the_certificate_of_a_webhooks_receiver_is_checked_as_an_older_server_asks() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let ca = TestCa::new("Webhook Receivers CA")?;
    let (receiver, taken) = https_server(&ca, &["127.0.0.1"]).await?;
    for (certificates, status) in [
        (json!({ "allowSelfSignedCertificates": false }), None),
        (
            json!({ "allowSelfSignedCertificates": false, "caCertificate": ca.pem() }),
            Some(StatusCode::OK),
        ),
        (
            json!({ "allowSelfSignedCertificates": true }),
            Some(StatusCode::OK),
        ),
    ] {
        let before = taken.load(Ordering::SeqCst);
        let webhook = json!({
            "url": format!("{receiver}/hooks/secret-of-the-receiver"), "eventType": "security",
            "payload": { "case": 1 }, "certificates": certificates, "projectId": PROJECT,
        });
        let (answered, said) = hand_over(&w, "webhook/send", &webhook).await?;
        let took = taken.load(Ordering::SeqCst) - before;
        match status {
            Some(status) => assert_eq!((answered, took), (status, 1), "{said}"),
            None => {
                assert!(answered.is_client_error() || answered.is_server_error());
                assert_eq!(took, 0, "{said}");
            }
        }
    }
    let logged: Vec<(String, String)> =
        sqlx::query_as(r#"SELECT "webhookUrl", "status" FROM "WebhookLog" ORDER BY "createdAt""#)
            .fetch_all(&w.pool)
            .await?;
    let statuses: Vec<&str> = logged.iter().map(|(_, status)| status.as_str()).collect();
    assert_eq!(statuses, ["Error", "Success", "Success"]);
    for (address, _) in &logged {
        assert!(!address.contains("secret-of-the-receiver"), "{address}");
    }
    Ok(())
}
