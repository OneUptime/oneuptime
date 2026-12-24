//! Whose it is that a message did not go out, in what the server keeps of its channels (#17138).
//! An address that does not exist, or a phone that gets no SMS, is its recipient's: the server's
//! admins read who it was, and the channel stays as it was. It fails when nobody gets anything.
//! Each test sends with the test button of one channel, through a stand-in of its provider.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::Router;
use chrono::{SecondsFormat, TimeDelta, Utc};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email::{
    MailTransport, SmtpAuth, SmtpRetries, SmtpTimeouts, SmtpTlsMode, SmtpTransport,
};
use ou_notifications::email_service::{
    EmailSendError, EmailSendOptions, MailService, MailTransports, OutgoingEmail,
};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::messaging_push::{TelegramClient, WhatsAppClient};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::saved_telephony::save_server_telephony;
use ou_notifications::server_test_sends::SmsDeliveryWait;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::email_support::{accept_all, smtp_server};
use crate::router_support::{
    post_json_with_headers, router, BoxError, Captured, FakeProvider, PostOffice, TestAuthFixture,
    TestResult,
};
use crate::telephony_support::PUBLIC_URL;

/// What a provider says of the next message.
#[derive(Debug, Clone, Copy)]
enum Says {
    Taken,
    /// Its recipient gets none.
    NotThem,
    /// The server is to send fewer.
    Fewer,
    /// The server's account is not let in.
    NotYou,
}

/// A channel of the server, with the button that tests it.
struct Channel {
    /// Its name in what is kept.
    name: &'static str,
    /// Where the button asks, and the field that says whom the test goes to.
    asks: &'static str,
    field: &'static str,
    people: [&'static str; 3],
    /// What is kept of a recipient who was refused, and of the channel when it is not let in.
    of_them: &'static str,
    of_the_account: &'static str,
    /// What its provider says now.
    says: &'static Mutex<Says>,
}

const PHONES: [&str; 3] = ["+14155550101", "+14155550102", "+14155550103"];

fn twilio(says: Says, is_call: bool) -> (u16, Value) {
    match says {
        Says::Taken => (201, json!({ "sid": "message-1", "status": "queued" })),
        Says::NotThem if is_call => (
            400,
            json!({ "code": 21214, "message": "'To' phone number cannot be reached" }),
        ),
        Says::NotThem => (
            400,
            json!({ "code": 21614, "message": "'To' number is not a valid mobile number" }),
        ),
        Says::Fewer => (
            400,
            json!({ "code": 14107, "message": "SMS send rate limit exceeded" }),
        ),
        Says::NotYou => (401, json!({ "code": 20003, "message": "Authenticate" })),
    }
}

fn meta(says: Says) -> (u16, Value) {
    let refusal = |status, code, message| {
        let error = json!({ "code": code, "message": message, "type": "OAuthException" });
        (status, json!({ "error": error }))
    };
    match says {
        Says::Taken => (200, json!({ "messages": [{ "id": "message-1" }] })),
        Says::NotThem => refusal(400, 131_026, "Message undeliverable"),
        Says::Fewer => refusal(400, 130_429, "Rate limit hit"),
        Says::NotYou => refusal(401, 190, "Error validating access token"),
    }
}

fn telegram(says: Says) -> (u16, Value) {
    let refusal = |status, why| {
        let refusal = json!({ "ok": false, "error_code": status, "description": why });
        (status, refusal)
    };
    match says {
        Says::Taken => (200, json!({ "ok": true, "result": { "message_id": 1 } })),
        Says::NotThem => refusal(403, "Forbidden: bot was blocked by the user"),
        Says::Fewer => refusal(429, "Too Many Requests: retry after 5"),
        Says::NotYou => refusal(401, "Unauthorized"),
    }
}

/// Twilio, Meta and Telegram, by what is asked of them.
fn provider(says: Says, asked: &Captured) -> (StatusCode, String) {
    let (status, answer) = if asked.path.starts_with("/2010-04-01/") {
        twilio(says, asked.path.contains("/Calls"))
    } else if asked.path.starts_with("/bot") {
        telegram(says)
    } else {
        meta(says)
    };
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::NOT_IMPLEMENTED),
        answer.to_string(),
    )
}

/// What the mail server says. One test alone sends emails.
static MAIL_SERVER_SAYS: Mutex<Says> = Mutex::new(Says::Taken);

fn mail_server(command: &str) -> &'static str {
    match (*MAIL_SERVER_SAYS.lock(), command.get(..4)) {
        (Says::NotThem, Some("RCPT")) => {
            "550 5.1.1 Recipient address rejected: User unknown in virtual mailbox table\r\n"
        }
        (Says::Fewer, Some("RCPT")) => "450 4.7.1 Error: too many messages, try again later\r\n",
        (Says::NotYou, Some("AUTH")) => "535 5.7.8 Error: authentication failed\r\n",
        _ => accept_all(command),
    }
}

/// The mail server that is saved, asked once for each email.
#[derive(Debug)]
struct AskedOnce;

#[async_trait]
impl MailTransports for AskedOnce {
    async fn transport(
        &self,
        server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(SmtpTransport {
            host: server.host.clone().unwrap_or_default(),
            port: server.port.unwrap_or_default(),
            pinned_addresses: Vec::new(),
            tls_mode: SmtpTlsMode::None,
            auth: SmtpAuth::Plain {
                username: "oneuptime".to_owned(),
                password: "made-up-for-a-test".to_owned(),
            },
            ehlo_domain: "oneuptime.example.com".to_owned(),
            oauth_service: None,
            timeouts: SmtpTimeouts::default(),
            retries: SmtpRetries {
                attempts: 1,
                base_delay: Duration::ZERO,
            },
        }))
    }

    fn server_sendgrid(&self, config: &SendGridConfig) -> Box<dyn MailTransport> {
        PostOffice::default().server_sendgrid(config)
    }
}

/// A server with every channel set up.
struct Server {
    _database: TestPgDatabase,
    pool: PgPool,
    mail: Arc<MailService>,
    app: Router,
    admin: TestAuthFixture,
}

impl Server {
    async fn start(says: &'static Mutex<Says>) -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let provider = FakeProvider::answering(move |asked| provider(*says.lock(), asked)).await?;
        let (mail_server, _) = smtp_server("220 mail.example.com ESMTP\r\n", mail_server).await?;
        let account = json!({
            "twilioAccountSID": "AC1", "twilioAuthToken": "token-1",
            "twilioPrimaryPhoneNumber": "+15550001111",
        });
        save_server_telephony(&pool, &account).await?;
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP',
                   "smtpHost" = '127.0.0.1', "smtpPort" = $1, "smtpAuthType" = 'None',
                   "smtpFromEmail" = 'oneuptime@example.com', "smtpFromName" = 'OneUptime',
                   "metaWhatsAppAccessToken" = 'token-2', "metaWhatsAppPhoneNumberId" = '10987654321',
                   "telegramBotToken" = 'token-3'"#,
        )
        .bind(i32::from(mail_server))
        .execute(&pool)
        .await?;

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mail = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(Arc::clone(&service))),
            Arc::new(AskedOnce),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings::default(),
            PUBLIC_URL.to_owned(),
        ));
        let mut whatsapp = WhatsAppClient::new(&provider.base_url);
        whatsapp.tries.begins_within = Duration::ZERO;
        let mut telegram = TelegramClient::new(&provider.base_url);
        telegram.tries.begins_within = Duration::ZERO;
        let admin = TestAuthFixture::build()?;
        let state = NotificationRouterState {
            mail_service: Some(Arc::clone(&mail)),
            twilio_api_base_url_override: Some(provider.base_url.clone()),
            whatsapp_client: Some(Arc::new(whatsapp)),
            telegram_client: Some(Arc::new(telegram)),
            sms_delivery_wait: SmsDeliveryWait {
                for_at_most: Duration::ZERO,
                ask_every: Duration::ZERO,
            },
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(admin.resolver.clone())
        .with_pg_stores(pool.clone(), service, None);
        Ok(Some(Self {
            _database: database,
            pool,
            mail,
            app: router(state),
            admin,
        }))
    }

    /// What is known of the channel after its test went to `recipient`.
    async fn tests(&self, channel: &Channel, recipient: &str) -> Result<Value, BoxError> {
        let headers = self.admin.master_admin_headers();
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let mut body = Map::new();
        body.insert(channel.field.to_owned(), json!(recipient));
        let body = Value::Object(body);
        let reply = post_json_with_headers(&self.app, channel.asks, &headers, &body).await?;
        // What the provider said is told to the admin with one of these.
        let is_told = matches!(reply.status, StatusCode::OK | StatusCode::BAD_REQUEST);
        assert!(is_told, "{}: {}", reply.status, reply.text());
        Ok(self.kept().await?[channel.name].clone())
    }

    async fn kept(&self) -> Result<Value, sqlx::Error> {
        let kept: Option<Value> =
            sqlx::query_scalar(r#"SELECT "serverSendingHealth" FROM "GlobalConfig""#)
                .fetch_one(&self.pool)
                .await?;
        Ok(kept.unwrap_or_default())
    }

    /// Lets the provider have asked for fewer messages since so many minutes.
    async fn slowed_down_since(&self, channel: &Channel, minutes: i64) -> TestResult {
        let mut kept = self.kept().await?;
        let since = Utc::now() - TimeDelta::minutes(minutes);
        let since = since.to_rfc3339_opts(SecondsFormat::Millis, true);
        assert!(kept[channel.name]["throttledSince"].is_string(), "{kept}");
        kept[channel.name]["throttledSince"] = json!(since);
        sqlx::query(r#"UPDATE "GlobalConfig" SET "serverSendingHealth" = $1"#)
            .bind(kept)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

/// Takes the recipients who were refused out of what is kept: them, each with this reason, and
/// what is left.
fn without_refusals(mut kept: Value, reason: &str) -> (Vec<String>, Value) {
    let refusals = kept
        .as_object_mut()
        .and_then(|kept| kept.remove("recipientRefusals"))
        .unwrap_or_default();
    let mut refused = Vec::new();
    for refusal in refusals.as_array().into_iter().flatten() {
        let said = refusal["reason"].as_str().unwrap_or_default();
        assert!(said.contains(reason), "{refusal}");
        refused.push(refusal["recipient"].as_str().unwrap_or_default().to_owned());
    }
    (refused, kept)
}

async fn check(channel: Channel) -> TestResult {
    let server = ou_testkit::or_skip!(Server::start(channel.says).await?);
    let [ada, ben, cleo] = channel.people;
    let provider_says = |what: Says| *channel.says.lock() = what;

    let working = server.tests(&channel, ada).await?;
    assert_eq!(working["status"], "working", "{working}");
    assert!(working["lastSucceededAt"].is_string(), "{working}");

    // Two who get none are named, the newest first, and the channel stays as it was.
    provider_says(Says::NotThem);
    server.tests(&channel, ben).await?;
    let kept = server.tests(&channel, cleo).await?;
    let (refused, rest) = without_refusals(kept, channel.of_them);
    assert_eq!(refused, [cleo, ben]);
    assert_eq!(rest, working);

    // A message that goes out to one of them takes them off the list.
    provider_says(Says::Taken);
    let kept = server.tests(&channel, cleo).await?;
    let (refused, _) = without_refusals(kept, channel.of_them);
    assert_eq!(refused, [ben]);

    // A provider that wants fewer messages is busy. The channel fails once that has lasted.
    provider_says(Says::Fewer);
    let kept = server.tests(&channel, ada).await?;
    assert_eq!(kept["status"], "working", "{kept}");
    server.slowed_down_since(&channel, 14).await?;
    let kept = server.tests(&channel, ada).await?;
    assert_eq!(kept["status"], "working", "{kept}");
    server.slowed_down_since(&channel, 15).await?;
    let kept = server.tests(&channel, ada).await?;
    assert_eq!(kept["status"], "failing", "{kept}");
    assert_eq!(kept["failureScope"], "throttled", "{kept}");
    provider_says(Says::Taken);
    let kept = server.tests(&channel, ada).await?;
    assert_eq!(kept["status"], "working", "{kept}");

    // Nobody gets anything from an account that is not let in: the channel fails at once.
    provider_says(Says::NotYou);
    let kept = server.tests(&channel, ada).await?;
    assert_eq!(kept["status"], "failing", "{kept}");
    assert_eq!(kept["failureScope"], "server", "{kept}");
    let why = kept["lastFailure"].as_str().unwrap_or_default();
    assert!(why.contains(channel.of_the_account), "{kept}");
    let (refused, _) = without_refusals(kept, channel.of_them);
    assert_eq!(refused, [ben]);
    Ok(())
}

#[tokio::test]
async fn an_address_the_mail_server_does_not_know_is_its_recipients() -> TestResult {
    check(Channel {
        name: "email",
        asks: "/server-test/email",
        field: "toEmail",
        people: ["ada@example.com", "ben@example.com", "cleo@example.com"],
        of_them: "User unknown in virtual mailbox table",
        of_the_account: "535 5.7.8 Error: authentication failed",
        says: &MAIL_SERVER_SAYS,
    })
    .await
}

#[tokio::test]
async fn a_number_that_gets_no_sms_is_its_recipients() -> TestResult {
    static SAYS: Mutex<Says> = Mutex::new(Says::Taken);
    check(Channel {
        name: "sms",
        asks: "/server-test/sms",
        field: "toPhone",
        people: PHONES,
        of_them: "Twilio error 21614: ",
        of_the_account: "Authenticate (Twilio error 20003)",
        says: &SAYS,
    })
    .await
}

#[tokio::test]
async fn a_number_that_cannot_be_called_is_its_recipients() -> TestResult {
    static SAYS: Mutex<Says> = Mutex::new(Says::Taken);
    check(Channel {
        name: "call",
        asks: "/server-test/call",
        field: "toPhone",
        people: PHONES,
        of_them: "Twilio error 21214: ",
        of_the_account: "Authenticate (Twilio error 20003)",
        says: &SAYS,
    })
    .await
}

#[tokio::test]
async fn a_number_without_whatsapp_is_its_recipients() -> TestResult {
    static SAYS: Mutex<Says> = Mutex::new(Says::Taken);
    check(Channel {
        name: "whatsapp",
        asks: "/whatsapp/test",
        field: "toPhone",
        people: PHONES,
        of_them: "Meta error 131026: ",
        of_the_account: "Error validating access token",
        says: &SAYS,
    })
    .await
}

#[tokio::test]
async fn a_person_who_blocked_the_telegram_bot_is_a_recipient_alone() -> TestResult {
    static SAYS: Mutex<Says> = Mutex::new(Says::Taken);
    check(Channel {
        name: "telegram",
        asks: "/telegram/test",
        field: "toChatId",
        people: ["700000001", "700000002", "700000003"],
        of_them: "Forbidden: bot was blocked by the user",
        of_the_account: "Unauthorized",
        says: &SAYS,
    })
    .await
}

/// Settings that are left blank ask no mail server for anything: they are "not set up", which the
/// pages say already, and no failure.
#[tokio::test]
async fn an_email_that_no_mail_server_was_asked_to_take_says_nothing_of_the_channel() -> TestResult
{
    static SAYS: Mutex<Says> = Mutex::new(Says::Taken);
    let server = ou_testkit::or_skip!(Server::start(&SAYS).await?);
    sqlx::query(r#"UPDATE "GlobalConfig" SET "smtpHost" = NULL"#)
        .execute(&server.pool)
        .await?;
    let email = OutgoingEmail {
        to_email: "ada@example.com".to_owned(),
        envelope: EmailEnvelope {
            subject: "Welcome".to_owned(),
            body: Some("<p>Welcome</p>".to_owned()),
            ..EmailEnvelope::default()
        },
        ..OutgoingEmail::default()
    };
    let sent = server.mail.send(&email, &EmailSendOptions::default()).await;
    assert!(sent.is_err());
    assert_eq!(server.kept().await?, Value::Null);
    Ok(())
}
