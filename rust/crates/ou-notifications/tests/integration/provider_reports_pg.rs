//! What a provider reports of a message while the database fails for a moment (#17532), through
//! the app's routes against a real PostgreSQL. Such a report is answered with a 5xx, so its
//! provider sends it again, and the one that comes again is written on the message's log, told to
//! the page the message was sent for, and counted once.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_delivery_ledger::DeliveryConfig;
use ou_http_kit::sign_oneuptime_webhook;
use ou_notifications::email_log::EMAIL_SENT_STATUS_MESSAGE;
use ou_notifications::on_call_answers::{OnCallKeypadAnswers, OnCallKeypadAnswersRelay};
use ou_notifications::router::alt_callbacks::StoreSmppReceipts;
use ou_notifications::router::{
    EmailEventSecrets, NotificationRouterState, PgNotificationDataStore,
};
use ou_notifications::saved_telephony::save_server_telephony;
use ou_notifications::smpp_session::{SmppDeliveryReceipt, SmppReceipts};
use ou_notifications::PgWhatsAppStatusStore;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::keys_reported_pg::Domain;
use crate::provider_webhooks::{telnyx_public_key, PostTo, Webhook, PUBLIC_BASE};
use crate::router_support::{counted_fields, router, send, BoxError, OwnLedger};
use crate::telephony_support::{page_status, save_account, seed_page};

type TestResult = Result<(), BoxError>;

/// The token in the address of a message's reports.
pub(super) const TOKEN: &str = "token-of-the-message";
/// What every provider signs with.
pub(super) const SECRET: &str = "the-secret-of-reports";
/// Every provider that says what became of an SMS, and of a call. Twilio says in a report of its
/// own that a machine answered.
const SMS_PROVIDERS: [&str; 8] = [
    "Twilio",
    "Gateway",
    "Telnyx",
    "Vonage",
    "Plivo",
    "AWS End User Messaging",
    "Azure Communication Services",
    "Sinch",
];
const CALL_PROVIDERS: [&str; 9] = [
    "Twilio",
    "Twilio's machine detection",
    "Gateway",
    "Telnyx",
    "Vonage",
    "Plivo",
    "Azure Communication Services",
    "Sinch",
    "SIP Voice Gateway",
];

/// What a report on a message is addressed to and signed with.
#[derive(Clone, Copy)]
struct Reported<'a> {
    id: Uuid,
    token: &'a str,
    secret: &'a str,
}

/// `provider`'s report that an SMS did not arrive, or that a call was not answered, and the
/// status it gives the message's log.
fn not_reached(
    provider: &str,
    is_call: bool,
    Reported { id, token, secret }: Reported<'_>,
) -> Result<(Webhook, &'static str), String> {
    let kind = if is_call { "call" } else { "sms" };
    let at = |name: &str| format!("/{kind}/{name}status-callback/{id}/{token}");
    // The ID the provider gave the message.
    let sent = format!("sent-{id}");
    let fields =
        |path: &str, fields: &[(&'static str, &str)]| Webhook::by(provider, secret, path, fields);
    let report = |path: &str, body: Value| Webhook::with_json(provider, secret, path, &body);
    Ok(match (provider, is_call) {
        ("Twilio", false) => (
            fields(
                &at(""),
                &[("MessageStatus", "undelivered"), ("ErrorCode", "30003")],
            )?,
            "Undelivered",
        ),
        ("Twilio", true) => (
            fields(&at(""), &[("CallStatus", "no-answer")])?,
            "Missed Call",
        ),
        ("Twilio's machine detection", _) => {
            let path = format!("/call/amd-callback/{id}/{token}");
            let answered_by = [("AnsweredBy", "machine_end_beep")];
            (
                Webhook::by("Twilio", secret, &path, &answered_by)?,
                "Voicemail",
            )
        }
        ("Gateway", _) => {
            let path = format!("/call-and-sms-gateway/status-callback/{kind}/{id}/{token}");
            let status = if is_call { "no-answer" } else { "undelivered" };
            let log = if is_call {
                "Missed Call"
            } else {
                "Undelivered"
            };
            (fields(&path, &[("status", status)])?, log)
        }
        ("Telnyx", false) => {
            let to = json!([{ "status": "delivery_failed" }]);
            let body = json!({ "data": { "payload": { "to": to } } });
            (report(&at("telnyx-"), body)?, "Undelivered")
        }
        ("Telnyx", true) => (
            fields(&at("telnyx-"), &[("CallStatus", "no-answer")])?,
            "Missed Call",
        ),
        ("Vonage", false) => (
            fields(&at("vonage-"), &[("status", "undeliverable")])?,
            "Undelivered",
        ),
        ("Vonage", true) => (
            fields(&at("vonage-"), &[("status", "timeout")])?,
            "Missed Call",
        ),
        ("Plivo", false) => (
            fields(&at("plivo-"), &[("Status", "undelivered")])?,
            "Undelivered",
        ),
        ("Plivo", true) => (
            fields(&at("plivo-"), &[("CallStatus", "no-answer")])?,
            "Missed Call",
        ),
        ("AWS End User Messaging", _) => {
            let event = json!({ "eventType": "TEXT_UNREACHABLE", "originationMessageId": sent });
            let body = json!({ "Type": "Notification", "Message": event.to_string() });
            (
                report(&format!("/sms/aws-status-callback/{secret}"), body)?,
                "Undelivered",
            )
        }
        ("Azure Communication Services", false) => {
            let data = json!({ "messageId": sent, "deliveryStatus": "Undeliverable" });
            let body = json!([{ "eventType": "Microsoft.Communication.SMSDeliveryReportReceived", "data": data }]);
            (
                report(&format!("/sms/azure-acs-events/{secret}"), body)?,
                "Undelivered",
            )
        }
        ("Azure Communication Services", true) => {
            let data = json!({ "resultInformation": { "code": 480, "subCode": 10037 } });
            let body =
                json!([{ "type": "Microsoft.Communication.CreateCallFailed", "data": data }]);
            (
                report(&format!("/call/azure-acs-events/{id}/{token}"), body)?,
                "Missed Call",
            )
        }
        ("Sinch", false) => {
            let path = at("sinch-");
            let body = json!({ "status": "Rejected" });
            (Webhook::with_json("", secret, &path, &body)?, "Undelivered")
        }
        ("Sinch", true) => {
            let secret = format!("key-1:{}", STANDARD.encode(secret));
            let body = json!({ "event": "dice", "callid": sent, "result": "NOANSWER", "reason": "TIMEOUT" });
            let path = "/call/sinch-voice-callback";
            (
                Webhook::with_json("Sinch", &secret, path, &body)?,
                "Missed Call",
            )
        }
        ("SIP Voice Gateway", _) => (
            fields(&at("sip-"), &[("status", "no-answer")])?,
            "Missed Call",
        ),
        _ => return Err(format!("{provider} reports on no {kind}")),
    })
}

/// What an account with `provider` holds: whose webhooks are signed with [`SECRET`].
fn account(provider: &str) -> Result<(Value, Value), String> {
    Ok(match provider {
        "Gateway" => (
            json!({ "url": "https://gateway.example.com" }),
            json!({ "secret": SECRET }),
        ),
        "Telnyx" => (
            json!({ "publicKey": telnyx_public_key(SECRET)? }),
            json!({}),
        ),
        "Vonage" => (json!({}), json!({ "signatureSecret": SECRET })),
        "Plivo" => (json!({ "authId": "MA1" }), json!({ "authToken": SECRET })),
        "AWS End User Messaging" => (json!({}), json!({ "webhookVerifyToken": SECRET })),
        "Azure Communication Services" => (json!({}), json!({ "webhookSecret": SECRET })),
        "Sinch" => (
            json!({ "applicationKey": "key-1" }),
            json!({ "applicationSecret": STANDARD.encode(SECRET) }),
        ),
        _ => (
            json!({ "gatewayUrl": "https://sip.example.com" }),
            json!({ "gatewaySecret": SECRET }),
        ),
    })
}

fn log_table(is_call: bool) -> &'static str {
    if is_call {
        "CallLog"
    } else {
        "SmsLog"
    }
}

/// An SMS or a call that pages somebody.
#[derive(Clone, Copy)]
pub(super) struct Paged {
    pub(super) id: Uuid,
    pub(super) page: Uuid,
    is_call: bool,
}

pub(super) struct Installation {
    _database: ou_testkit::TestPgDatabase,
    pub(super) pool: PgPool,
    service: Arc<PgService>,
    app: Router,
    /// Stands in for the domain that a pressed key is handed to.
    pub(super) domain: Arc<Domain>,
}

impl Installation {
    /// One whose own messages go out through Twilio.
    pub(super) async fn new() -> Result<Option<Self>, BoxError> {
        Self::asking_twilio_at(None).await
    }

    /// The same, whose Twilio is at `base`.
    pub(super) async fn asking_twilio_at(base: Option<&str>) -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let twilio = json!({
            "twilioAccountSID": "AC1",
            "twilioAuthToken": SECRET,
            "twilioPrimaryPhoneNumber": "+15550001111",
        });
        save_server_telephony(&pool, &twilio).await?;
        sqlx::raw_sql(
            r#"CREATE FUNCTION fail_for_a_moment() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN RAISE EXCEPTION 'the disk is full'; END $$"#,
        )
        .execute(&pool)
        .await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let domain = Arc::new(Domain::default());
        let keypad_answers = OnCallKeypadAnswersRelay::default();
        assert!(keypad_answers.fill(Arc::clone(&domain) as Arc<dyn OnCallKeypadAnswers>));
        let state = NotificationRouterState {
            keypad_answers,
            whatsapp_app_secret: Some(SECRET.to_owned()),
            whatsapp_statuses: Arc::new(PgWhatsAppStatusStore::new(pool.clone())),
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            twilio_api_base_url_override: base.map(str::to_owned),
            email_event_secrets: EmailEventSecrets {
                postmark_basic_username: Some("postmark".to_owned()),
                postmark_basic_password: Some(SECRET.to_owned()),
                ..EmailEventSecrets::default()
            },
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None);
        Ok(Some(Self {
            _database: database,
            app: router(state),
            pool,
            service,
            domain,
        }))
    }

    /// Somebody of a new project was paged through its account with `provider`, or the server's
    /// with Twilio.
    pub(super) async fn paged_through(
        &self,
        provider: &str,
        is_call: bool,
    ) -> Result<Paged, BoxError> {
        let [project, user, page, id] = std::array::from_fn(|_| Uuid::new_v4());
        seed_page(&self.pool, project, user, page).await?;
        if !provider.starts_with("Twilio") {
            let (settings, secrets) = account(provider)?;
            save_account(
                &self.service,
                &project.to_string(),
                provider,
                settings,
                &secrets,
            )
            .await?;
        }
        let insert = if is_call {
            r#"INSERT INTO "CallLog" ("_id", "projectId", "toNumber", "callData", "status", "statusCallbackToken", "userOnCallLogTimelineId", "providerCallId", "version")
               VALUES ($1, $2, '+14155550100', '{}', 'Calling', $3, $4, $5, 1)"#
        } else {
            r#"INSERT INTO "SmsLog" ("_id", "projectId", "toNumber", "status", "statusCallbackToken", "userOnCallLogTimelineId", "providerMessageId", "version")
               VALUES ($1, $2, '+14155550100', 'Sending', $3, $4, $5, 1)"#
        };
        sqlx::query(insert)
            .bind(id)
            .bind(project)
            .bind(TOKEN)
            .bind(page)
            .bind(format!("sent-{id}"))
            .execute(&self.pool)
            .await?;
        Ok(Paged { id, page, is_call })
    }

    pub(super) async fn run(&self, sql: &str) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Nothing can be read from or written to `table` until [`Self::brings_back`].
    async fn loses(&self, table: &str) -> TestResult {
        self.run(&format!(r#"ALTER TABLE "{table}" RENAME TO "Lost""#))
            .await
    }

    async fn brings_back(&self, table: &str) -> TestResult {
        self.run(&format!(r#"ALTER TABLE "Lost" RENAME TO "{table}""#))
            .await
    }

    /// No row of `table` can be changed until [`Self::writes_again`].
    pub(super) async fn cannot_write(&self, table: &str) -> TestResult {
        self.run(&format!(
            r#"CREATE TRIGGER failing BEFORE UPDATE ON "{table}"
               FOR EACH ROW EXECUTE FUNCTION fail_for_a_moment()"#
        ))
        .await
    }

    pub(super) async fn writes_again(&self, table: &str) -> TestResult {
        self.run(&format!(r#"DROP TRIGGER failing ON "{table}""#))
            .await
    }

    pub(super) async fn answers(&self, report: &Webhook) -> Result<StatusCode, BoxError> {
        Ok(report.post_to(&self.app).await?.status)
    }

    /// What Meta reports of a WhatsApp message that went to `to`.
    async fn hears_from_meta(&self, project: Uuid, to: &str, mut report: Value) -> TestResult {
        let message = format!("wamid.{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"INSERT INTO "WhatsAppLog" ("projectId", "toNumber", "status", "whatsAppMessageId", "version")
               VALUES ($1, $2, 'Sent', $3, 1)"#,
        )
        .bind(project)
        .bind(to)
        .bind(&message)
        .execute(&self.pool)
        .await?;
        report["id"] = json!(message);
        report["recipient_id"] = json!(to.trim_start_matches('+'));
        let changes = json!([{ "value": { "statuses": [report] } }]);
        let event =
            json!({ "object": "whatsapp_business_account", "entry": [{ "changes": changes }] });
        let event = event.to_string();
        let request = Request::builder()
            .method("POST")
            .uri("/api/notification/whatsapp/webhook")
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                "x-hub-signature-256",
                sign_oneuptime_webhook(SECRET, event.as_bytes()),
            )
            .body(Body::from(event))?;
        let reply = send(&self.app, request).await?;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        Ok(())
    }

    /// An email went out to `to` at example.com, and Postmark calls it `to`: the log of it. It went
    /// for `page`, or `through` a mail server of the project's own.
    async fn emailed(
        &self,
        project: Uuid,
        to: &str,
        page: Option<Uuid>,
        through: Option<Uuid>,
    ) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r#"INSERT INTO "EmailLog" ("projectId", "toEmail", "subject", "status", "statusMessage", "providerMessageId", "userOnCallLogTimelineId", "projectSmtpConfigId", "version")
               VALUES ($1, $2, 'Disk full', 'Success', $3, $4, $5, $6, 1) RETURNING "_id""#,
        )
        .bind(project)
        .bind(format!("{to}@example.com"))
        .bind(EMAIL_SENT_STATUS_MESSAGE)
        .bind(to)
        .bind(page)
        .bind(through)
        .fetch_one(&self.pool)
        .await
    }

    /// A mail server of the project's own.
    async fn mail_server(&self, project: Uuid) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r#"INSERT INTO "ProjectSMTPConfig" ("projectId", "name", "slug", "fromEmail", "fromName", "version")
               VALUES ($1, 'Theirs', 'theirs', 'ops@example.com', 'Ops', 1) RETURNING "_id""#,
        )
        .bind(project)
        .fetch_one(&self.pool)
        .await
    }

    /// What the log of an email says, and its page: the status and the words of each.
    async fn says_of_email(&self, log: Uuid, page: Uuid) -> Result<[Said; 2], sqlx::Error> {
        let of_log = r#"SELECT "status", "statusMessage" FROM "EmailLog" WHERE "_id" = $1"#;
        let of_page =
            r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#;
        Ok([
            sqlx::query_as(of_log)
                .bind(log)
                .fetch_one(&self.pool)
                .await?,
            sqlx::query_as(of_page)
                .bind(page)
                .fetch_one(&self.pool)
                .await?,
        ])
    }

    /// What Postmark reports of an email.
    async fn hears_from_postmark(&self, event: Value) -> Result<StatusCode, BoxError> {
        let credentials = STANDARD.encode(format!("postmark:{SECRET}"));
        let request = Request::builder()
            .method("POST")
            .uri("/api/notification/email/events/postmark")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Basic {credentials}"))
            .body(Body::from(event.to_string()))?;
        Ok(send(&self.app, request).await?.status)
    }

    /// What the server knows of its own `channel`.
    async fn knows_of(&self, channel: &str) -> Result<Value, BoxError> {
        let query = r#"SELECT COALESCE("serverSendingHealth" -> $1, 'null') FROM "GlobalConfig""#;
        Ok(sqlx::query_scalar(query)
            .bind(channel)
            .fetch_one(&self.pool)
            .await?)
    }

    /// What the log of `message` says, and its page.
    async fn says(&self, message: Paged) -> Result<[Option<String>; 2], BoxError> {
        let table = log_table(message.is_call);
        let query = format!(r#"SELECT "status" FROM "{table}" WHERE "_id" = $1"#);
        let log = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .bind(message.id)
            .fetch_one(&self.pool)
            .await?;
        Ok([log, page_status(&self.pool, message.page).await?])
    }
}

/// The status and the words of a log.
type Said = (Option<String>, Option<String>);

/// What a page says whose message did not reach anybody.
fn page_of(is_call: bool) -> &'static str {
    if is_call {
        "Not Answered"
    } else {
        "Error"
    }
}

fn every_provider() -> impl Iterator<Item = (&'static str, bool)> {
    let sms = SMS_PROVIDERS.map(|provider| (provider, false));
    sms.into_iter()
        .chain(CALL_PROVIDERS.map(|provider| (provider, true)))
}

#[tokio::test]
async fn a_report_the_database_did_not_take_is_taken_when_it_comes_again() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    let ledger = OwnLedger::install().await?;
    let page_table = "UserOnCallLogTimeline";
    for (provider, is_call) in every_provider() {
        let message = installation.paged_through(provider, is_call).await?;
        let reported = Reported {
            id: message.id,
            token: TOKEN,
            secret: SECRET,
        };
        let (report, status) = not_reached(provider, is_call, reported)?;
        let table = log_table(is_call);
        let before = Some(if is_call { "Calling" } else { "Sending" });
        let what = format!("{provider}: {}", report.path);

        installation.loses(table).await?;
        let unread = installation.answers(&report).await?;
        installation.brings_back(table).await?;
        assert_eq!(
            unread,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{what}, not read"
        );

        installation.cannot_write(table).await?;
        let unwritten = installation.answers(&report).await?;
        installation.writes_again(table).await?;
        assert_eq!(
            unwritten,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{what}, not written"
        );
        let [log, page] = installation.says(message).await?;
        assert_eq!(
            [log.as_deref(), page.as_deref()],
            [before, Some("Sent")],
            "{what}"
        );

        // The log has it this time, and the page does not.
        installation.cannot_write(page_table).await?;
        let untold = installation.answers(&report).await?;
        installation.writes_again(page_table).await?;
        assert_eq!(
            untold,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{what}, page not told"
        );
        let [log, page] = installation.says(message).await?;
        assert_eq!(
            [log.as_deref(), page.as_deref()],
            [Some(status), Some("Sent")],
            "{what}"
        );

        for _ in 0..2 {
            assert_eq!(
                installation.answers(&report).await?,
                StatusCode::OK,
                "{what}"
            );
            let [log, page] = installation.says(message).await?;
            let now = [Some(status), Some(page_of(is_call))];
            assert_eq!([log.as_deref(), page.as_deref()], now, "{what}");
        }
    }

    let Some(ledger) = ledger else {
        return Ok(());
    };
    // Twilio's report of the end of a call counts it, not the one that a machine answered.
    let calls = CALL_PROVIDERS.len() - 1;
    let messages = SMS_PROVIDERS.len() + calls;
    let read = ledger.counted(u64::try_from(messages)?).await?;
    let counted = |channel: &str| -> u64 {
        let fields = counted_fields(&read).into_iter();
        let of_channel = fields.filter(|(field, _)| field.starts_with(channel));
        of_channel.map(|(_, count)| count).sum()
    };
    assert_eq!(counted("sms|"), u64::try_from(SMS_PROVIDERS.len())?);
    assert_eq!(counted("call|"), u64::try_from(calls)?);
    Ok(())
}

/// Nobody is to send a report again that names a message OneUptime does not have, and nobody's
/// report is taken that does not know the message's token or the account's secret.
#[tokio::test]
async fn a_report_nobody_can_take_is_not_asked_for_again() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    for (provider, is_call) in every_provider() {
        let message = installation.paged_through(provider, is_call).await?;
        let status = |id: Uuid, token: &'static str, secret: &'static str| {
            let report = not_reached(provider, is_call, Reported { id, token, secret });
            let installation = &installation;
            async move { installation.answers(&report?.0).await }
        };
        let gone = status(Uuid::new_v4(), TOKEN, SECRET).await?;
        assert_eq!(gone, StatusCode::OK, "{provider}, call: {is_call}");

        // AWS, Azure's SMS and Sinch's calls have one address for all messages of an account.
        let has_token = !matches!(
            (provider, is_call),
            ("AWS End User Messaging", _)
                | ("Azure Communication Services", false)
                | ("Sinch", true)
        );
        if has_token {
            let refused = status(message.id, "another-token", SECRET).await?;
            assert_eq!(
                refused,
                StatusCode::FORBIDDEN,
                "{provider}, call: {is_call}"
            );
        }
        // Sinch's reports of an SMS and Azure's of a call have the token alone.
        let is_signed = !matches!(
            (provider, is_call),
            ("Sinch", false) | ("Azure Communication Services", true)
        );
        if is_signed {
            let refused = status(message.id, TOKEN, "another-secret").await?;
            assert_eq!(
                refused,
                StatusCode::FORBIDDEN,
                "{provider}, call: {is_call}"
            );
        }
        let before = Some(if is_call { "Calling" } else { "Sending" });
        let [log, page] = installation.says(message).await?;
        assert_eq!(
            [log.as_deref(), page.as_deref()],
            [before, Some("Sent")],
            "{provider}"
        );
    }
    Ok(())
}

/// Until `count` statements wait for a row that another holds.
async fn until_waiting(pool: &PgPool, count: i64) -> TestResult {
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await?;
        if waiting >= count {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Err(format!("{count} reports did not wait for the log").into())
}

/// Two reports of one message come at the same moment, and both have read its log before either
/// writes it: how the message ended is what stays, whichever is written first.
#[tokio::test]
async fn how_a_message_ended_outlasts_a_report_of_the_same_moment() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    for (is_call, ends_first) in [(false, false), (false, true), (true, false), (true, true)] {
        // Of a call that rings, Twilio's report writes nothing.
        let (provider, under_way) = if is_call {
            ("Gateway", ("status", "ringing"))
        } else {
            ("Twilio", ("MessageStatus", "sent"))
        };
        let message = installation.paged_through(provider, is_call).await?;
        let reported = Reported {
            id: message.id,
            token: TOKEN,
            secret: SECRET,
        };
        let (ended, status) = not_reached(provider, is_call, reported)?;
        let under_way = Webhook::by(provider, SECRET, &ended.path, &[under_way])?;
        let mut reports = [under_way, ended];
        if ends_first {
            reports.reverse();
        }

        let mut holds = installation.pool.begin().await?;
        let table = log_table(is_call);
        let lock = format!(r#"SELECT 1 FROM "{table}" WHERE "_id" = $1 FOR UPDATE"#);
        sqlx::query(sqlx::AssertSqlSafe(lock))
            .bind(message.id)
            .execute(&mut *holds)
            .await?;
        let mut posted = Vec::new();
        for (before, report) in reports.into_iter().enumerate() {
            let app = installation.app.clone();
            posted.push(tokio::spawn(async move {
                let answer = report.post_to(&app).await;
                answer
                    .map(|answer| answer.status)
                    .map_err(|error| error.to_string())
            }));
            until_waiting(&installation.pool, i64::try_from(before)? + 1).await?;
        }
        holds.commit().await?;
        for answer in posted {
            assert_eq!(answer.await??, StatusCode::OK);
        }
        let [log, page] = installation.says(message).await?;
        assert_eq!(
            [log.as_deref(), page.as_deref()],
            [Some(status), Some(page_of(is_call))],
            "call: {is_call}, its end first: {ends_first}"
        );
    }
    Ok(())
}

/// An SMSC does not say again what became of an SMS, so OneUptime writes it again.
#[tokio::test]
async fn an_smsc_s_receipt_is_written_once_the_database_is_back() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    let message = installation.paged_through("Twilio", false).await?;
    let store =
        PgNotificationDataStore::new(installation.pool.clone(), Arc::clone(&installation.service));
    let receipts = StoreSmppReceipts::new(Arc::new(store));
    let receipt = SmppDeliveryReceipt {
        message_id: format!("sent-{}", message.id),
        stat: "UNDELIV".to_owned(),
        status: "Undelivered",
        err: Some("034".to_owned()),
        is_final: true,
        raw_text: String::new(),
    };
    installation.loses("SmsLog").await?;
    let written = tokio::spawn(async move {
        receipts.receipt(receipt, DeliveryConfig::Server).await;
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        !written.is_finished(),
        "nothing was written, and it is not tried again"
    );
    installation.brings_back("SmsLog").await?;
    written.await?;
    let [log, page] = installation.says(message).await?;
    let now = [Some("Undelivered"), Some("Error")];
    assert_eq!([log.as_deref(), page.as_deref()], now);
    Ok(())
}

/// The email of a page bounced: its mail service is asked to say so again until both the email's
/// log and the page have it.
#[tokio::test]
async fn a_bounce_the_database_did_not_take_is_taken_when_it_comes_again() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    let [project, user, page] = std::array::from_fn(|_| Uuid::new_v4());
    seed_page(&installation.pool, project, user, page).await?;
    let email = installation
        .emailed(project, "ada", Some(page), None)
        .await?;
    let bounce = json!({
        "RecordType": "Bounce", "Type": "HardBounce", "TypeCode": 1, "ID": 42,
        "MessageID": "ada", "Email": "ada@example.com",
        "Description": "The mailbox does not exist.",
    });
    let arrives = || installation.hears_from_postmark(bounce.clone());
    let says = || async {
        let [(log, _), (on_page, _)] = installation.says_of_email(email, page).await?;
        Ok::<_, BoxError>([log, on_page])
    };

    installation.cannot_write("EmailLog").await?;
    assert_eq!(arrives().await?, StatusCode::SERVICE_UNAVAILABLE);
    installation.writes_again("EmailLog").await?;
    let [log, on_page] = says().await?;
    assert_eq!(
        [log.as_deref(), on_page.as_deref()],
        [Some("Success"), Some("Sent")]
    );

    installation.cannot_write("UserOnCallLogTimeline").await?;
    assert_eq!(arrives().await?, StatusCode::SERVICE_UNAVAILABLE);
    installation.writes_again("UserOnCallLogTimeline").await?;
    let [log, on_page] = says().await?;
    assert_eq!(
        [log.as_deref(), on_page.as_deref()],
        [Some("Bounced"), Some("Sent")]
    );

    for _ in 0..2 {
        assert_eq!(arrives().await?, StatusCode::OK);
        let [log, on_page] = says().await?;
        assert_eq!(
            [log.as_deref(), on_page.as_deref()],
            [Some("Bounced"), Some("Error")]
        );
    }
    Ok(())
}

/// The server's own business account is locked: every admin is told so with the first message, and
/// until one arrives. A number without WhatsApp is that number's.
#[tokio::test]
async fn what_meta_reports_says_how_the_servers_whatsapp_is() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    let [project, user, page] = std::array::from_fn(|_| Uuid::new_v4());
    seed_page(&installation.pool, project, user, page).await?;
    let failed = |code: u32, title: &str| {
        let error = json!({ "code": code, "title": title });
        json!({ "status": "failed", "errors": [error] })
    };
    for (to, report, fails_with) in [
        (
            "+14155550101",
            failed(131_026, "Message undeliverable"),
            None,
        ),
        (
            "+14155550102",
            failed(131_031, "Business Account locked"),
            Some("Meta error 131031: Meta has locked the WhatsApp Business account."),
        ),
        // One that is on its way has not arrived.
        (
            "+14155550103",
            json!({ "status": "sent" }),
            Some("Meta error 131031: Meta has locked the WhatsApp Business account."),
        ),
        ("+14155550104", json!({ "status": "delivered" }), None),
    ] {
        installation.hears_from_meta(project, to, report).await?;
        let known = installation.knows_of("whatsapp").await?;
        let fails = known["deliveryFailingSince"].as_str();
        assert_eq!(fails.is_some(), fails_with.is_some(), "{to}: {known}");
        assert_eq!(known["lastDeliveryFailure"].as_str(), fails_with, "{to}");
        let not_reached = &known["recipientRefusals"];
        assert_eq!(not_reached.as_array().map(Vec::len), Some(1), "{known}");
        assert_eq!(not_reached[0]["recipient"], "+14155550101");
    }
    Ok(())
}

/// An address whose mail server refuses an email is listed with those the server could not reach,
/// until an email arrives there. An invitation has no log. An email that went out through the mail
/// server of a project says nothing of the server's.
#[tokio::test]
async fn a_bounce_says_which_address_the_servers_email_does_not_reach() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    let [project, user, page] = std::array::from_fn(|_| Uuid::new_v4());
    seed_page(&installation.pool, project, user, page).await?;
    let mail_server = installation.mail_server(project).await?;
    for (message, through) in [("logged", None), ("theirs", Some(mail_server))] {
        installation
            .emailed(project, message, None, through)
            .await?;
    }
    let messages = ["logged", "invitation", "theirs"];
    for message in messages {
        let bounced = json!({
            "RecordType": "Bounce", "Type": "HardBounce", "TypeCode": 1, "MessageID": message,
            "Email": format!("{message}@example.com"),
            "Description": "The mailbox does not exist.",
        });
        let status = installation.hears_from_postmark(bounced).await?;
        assert_eq!(status, StatusCode::OK, "{message}");
    }
    let known = installation.knows_of("email").await?;
    let not_reached = known["recipientRefusals"].as_array().cloned();
    let not_reached = not_reached.unwrap_or_default();
    let who: Vec<&str> = not_reached
        .iter()
        .filter_map(|refusal| refusal["recipient"].as_str())
        .collect();
    assert_eq!(who, ["invitation@example.com", "logged@example.com"]);
    for refusal in &not_reached {
        let why = refusal["reason"].as_str().unwrap_or_default();
        let refused = "The recipient's mail server refused the email for good: ";
        assert!(why.starts_with(refused), "{why}");
        assert!(why.ends_with("The mailbox does not exist."), "{why}");
    }
    assert!(known.get("deliveryFailingSince").is_none(), "{known}");

    for message in ["another", "invitation"] {
        let arrived = json!({
            "RecordType": "Delivery", "MessageID": format!("{message}, again"),
            "Recipient": format!("{message}@example.com"),
        });
        installation.hears_from_postmark(arrived).await?;
    }
    let known = installation.knows_of("email").await?;
    let left = &known["recipientRefusals"];
    assert_eq!(left.as_array().map(Vec::len), Some(1), "{known}");
    assert_eq!(left[0]["recipient"], "logged@example.com");
    Ok(())
}

/// The project reads in the log of an email who said that it arrived, and why it did not. What
/// Postmark tries again, an out-of-office answer and what is said of another address leave the
/// log and its page as they were, and so does what Postmark gave up after the email arrived.
#[tokio::test]
async fn the_log_of_an_email_says_what_became_of_it() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    let [project, user, page] = std::array::from_fn(|_| Uuid::new_v4());
    seed_page(&installation.pool, project, user, page).await?;
    let log = installation
        .emailed(project, "ada", Some(page), None)
        .await?;
    let [_, page_before] = installation.says_of_email(log, page).await?;
    let arrived = "Email sent successfully. Postmark reported that the recipient's mail server \
                   accepted the email.";
    let refused = "The recipient's mail server refused the email for good: smtp;550 5.1.1 User \
                   unknown.";
    let on_page = "Delivery status: Bounced. Provider error code: 5.1.1. Provider error: \
                   smtp;550 5.1.1 User unknown.";
    let bounce = |kind: &str, to: &str| {
        json!({
            "RecordType": "Bounce", "Type": kind, "MessageID": "ada", "Email": to,
            "Details": "smtp;550 5.1.1 User unknown.",
        })
    };
    let ada = "ada@example.com";
    let delivery = json!({ "RecordType": "Delivery", "MessageID": "ada", "Recipient": ada });
    for (event, status, said, is_page_told) in [
        (
            bounce("AutoResponder", ada),
            "Success",
            EMAIL_SENT_STATUS_MESSAGE,
            false,
        ),
        (
            bounce("Transient", ada),
            "Success",
            EMAIL_SENT_STATUS_MESSAGE,
            false,
        ),
        (
            bounce("HardBounce", "copy@example.com"),
            "Success",
            EMAIL_SENT_STATUS_MESSAGE,
            false,
        ),
        (delivery, "Delivered", arrived, false),
        (bounce("AutoResponder", ada), "Delivered", arrived, false),
        (bounce("SoftBounce", ada), "Delivered", arrived, false),
        (
            bounce("HardBounce", "ADA@example.com"),
            "Bounced",
            refused,
            true,
        ),
    ] {
        let answer = installation.hears_from_postmark(event.clone()).await?;
        assert_eq!(answer, StatusCode::OK, "{event}");
        let [of_log, of_page] = installation.says_of_email(log, page).await?;
        let now = (Some(status.to_owned()), Some(said.to_owned()));
        assert_eq!(of_log, now, "{event}");
        let page_now = if is_page_told {
            (Some("Error".to_owned()), Some(on_page.to_owned()))
        } else {
            page_before.clone()
        };
        assert_eq!(of_page, page_now, "{event}");
    }
    Ok(())
}

/// An email that its mail service took and did not deliver itself, or gave up, is no success and no
/// bounce: its log says why, and its page says that the email did not arrive.
#[tokio::test]
async fn an_email_its_mail_service_did_not_deliver_says_so_in_its_log_and_on_its_page() -> TestResult
{
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    for (kind, details, log_says, page_says) in [
        (
            "SoftBounce",
            "smtp;452 4.2.2 Mailbox full",
            "Postmark did not deliver the email: smtp;452 4.2.2 Mailbox full",
            "Delivery status: Undelivered. Provider error code: 4.2.2. Provider error: smtp;452 \
             4.2.2 Mailbox full.",
        ),
        (
            "ManuallyDeactivated",
            "The address is on the list.",
            "Postmark did not deliver the email: The address is on the list.",
            "Delivery status: Undelivered. Provider error: The address is on the list.",
        ),
    ] {
        let [project, user, page] = std::array::from_fn(|_| Uuid::new_v4());
        seed_page(&installation.pool, project, user, page).await?;
        let log = installation
            .emailed(project, kind, Some(page), None)
            .await?;
        let event = json!({
            "RecordType": "Bounce", "Type": kind, "MessageID": kind, "Details": details,
            "Email": format!("{kind}@example.com"),
        });
        // Postmark says again what was not answered in time.
        for _ in 0..2 {
            let answer = installation.hears_from_postmark(event.clone()).await?;
            assert_eq!(answer, StatusCode::OK, "{event}");
            let says = installation.says_of_email(log, page).await?;
            let expected =
                [log_says, page_says].map(|said| (Some("Error".to_owned()), Some(said.to_owned())));
            assert_eq!(says, expected, "{kind}");
        }
    }
    Ok(())
}

/// OneUptime Health > Delivery counts what became of an email once, by whose mail server it went
/// out through: one without a log, such as an invitation, is the server's own. One that its mail
/// service gave up is none of the bounces.
#[tokio::test]
async fn what_became_of_an_email_is_counted_with_its_log_and_without() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    let Some(ledger) = OwnLedger::install().await? else {
        return Ok(());
    };
    let [project, user, page] = std::array::from_fn(|_| Uuid::new_v4());
    seed_page(&installation.pool, project, user, page).await?;
    let mail_server = installation.mail_server(project).await?;
    installation
        .emailed(project, "paged", Some(page), None)
        .await?;
    installation
        .emailed(project, "theirs", None, Some(mail_server))
        .await?;
    let bounce = |kind: &str, to: &str| {
        json!({
            "RecordType": "Bounce", "Type": kind, "MessageID": to,
            "Email": format!("{to}@example.com"), "Details": "550 5.1.1 User unknown",
        })
    };
    for event in [
        bounce("HardBounce", "paged"),
        bounce("HardBounce", "theirs"),
        bounce("HardBounce", "invited"),
        bounce("AutoResponder", "away"),
        bounce("SoftBounce", "full"),
        json!({ "RecordType": "Delivery", "MessageID": "a", "Recipient": "ada@example.com" }),
        json!({ "RecordType": "SpamComplaint", "MessageID": "b", "Email": "bob@example.com" }),
    ] {
        // Postmark says again what was not answered in time.
        for _ in 0..2 {
            let answer = installation.hears_from_postmark(event.clone()).await?;
            assert_eq!(answer, StatusCode::OK, "{event}");
        }
    }
    let read = ledger.counted(6).await?;
    let counted = counted_fields(&read);
    let expected = [
        "email|project|0|undelivered|smtp:550",
        "email|server|0|complained|",
        "email|server|0|delivered|",
        "email|server|0|given_up|smtp:550",
        "email|server|0|undelivered|smtp:550",
        "email|server|1|undelivered|smtp:550",
    ];
    assert_eq!(counted, expected.map(|field| (field.to_owned(), 1)));
    Ok(())
}
