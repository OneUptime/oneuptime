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

    async fn run(&self, sql: &str) -> TestResult {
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
        let message = installation.paged_through("Twilio", is_call).await?;
        let reported = Reported {
            id: message.id,
            token: TOKEN,
            secret: SECRET,
        };
        let (ended, status) = not_reached("Twilio", is_call, reported)?;
        let under_way = [if is_call {
            ("CallStatus", "ringing")
        } else {
            ("MessageStatus", "sent")
        }];
        let under_way = Webhook::by("Twilio", SECRET, &ended.path, &under_way)?;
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
    let [project, user, page, email] = std::array::from_fn(|_| Uuid::new_v4());
    seed_page(&installation.pool, project, user, page).await?;
    sqlx::query(
        r#"INSERT INTO "EmailLog" ("_id", "projectId", "toEmail", "subject", "status", "providerMessageId", "userOnCallLogTimelineId", "version")
           VALUES ($1, $2, 'ada@example.com', 'Disk full', 'Success', 'message-1', $3, 1)"#,
    )
    .bind(email)
    .bind(project)
    .bind(page)
    .execute(&installation.pool)
    .await?;
    let bounce = json!({
        "RecordType": "Bounce", "Type": "HardBounce", "TypeCode": 1, "ID": 42,
        "MessageID": "message-1", "Email": "ada@example.com",
        "Description": "The mailbox does not exist.",
    });
    let credentials = STANDARD.encode(format!("postmark:{SECRET}"));
    let arrives = || async {
        let request = Request::builder()
            .method("POST")
            .uri("/api/notification/email/events/postmark")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Basic {credentials}"))
            .body(Body::from(bounce.to_string()))?;
        Ok::<_, BoxError>(send(&installation.app, request).await?.status)
    };
    let says = || async {
        let log: Option<String> =
            sqlx::query_scalar(r#"SELECT "status" FROM "EmailLog" WHERE "_id" = $1"#)
                .bind(email)
                .fetch_one(&installation.pool)
                .await?;
        Ok::<_, BoxError>([log, page_status(&installation.pool, page).await?])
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
