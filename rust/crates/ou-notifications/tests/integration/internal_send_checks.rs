//! The Notification service's internal send routes hold a message for a project to what Node's
//! senders held it to (#15518), against a real PostgreSQL with each provider faked on 127.0.0.1:
//! nothing for a project a master admin blocked, nothing on a channel the project turned off,
//! nothing the project's balance cannot pay for where the server bills - each counted for
//! OneUptime Health > Delivery as not sent, and the SMS and calls logged with why - and a message
//! that went out on the server's account paid from the project's balance.
use crate::router_support::{
    counted_fields, post_json, router, BoxError, FakeProvider, OwnLedger, RecordingMailTransport,
};
use async_trait::async_trait;
use axum::http::StatusCode;
use axum::Router;
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    read_server_email_environment, EmailServer, SendGridConfig,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::{TelegramClient, WhatsAppClient};
use ou_notifications::project_messaging::{
    channels_switched, check_project_channel_gate_with_notice, ChannelGateOutcome,
    MessageForProject, MessagingCostConfig, PaidMessagingChannel, ProjectSendChecks,
};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::voice_sms::TwilioClient;
use ou_notifications::PgWhatsAppStatusStore;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), BoxError>;

// concat! keeps GitHub's secret scanning from reading this test value as a real account SID.
const ACCOUNT_SID: &str = concat!("AC", "0123456789abcdef0123456789abcdef");
const TO: &str = "+15557654321";
const BLOCKED: &str = "This project has been blocked. Please contact your administrator.";
/// Why a message on a channel that is off, or on a balance that is used up, was not sent.
const SMS_OFF: &str = "SMS is off in this project. A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.";
const CALLS_OFF: &str = "Phone calls are off in this project. A Project Owner, a Billing Admin or someone with Manage Billing can turn them on in Project Settings > Notifications > Notification Channels.";
const USED_UP: &str = "This project's balance is used up. A Project Owner or someone with Manage Billing can add balance in Project Settings > Notifications > Notification Channels.";

/// What each message costs on these tests' billed server.
fn costs() -> MessagingCostConfig {
    MessagingCostConfig {
        sms_default_cents: 5,
        sms_high_risk_cents: 12,
        call_default_cents_per_min: 7,
        call_high_risk_cents_per_min: 9,
        whatsapp_default_cents: 3,
        telegram_default_cents: 2,
    }
}

/// A project's switches and balance.
struct ProjectSettings {
    is_blocked: bool,
    channels_on: bool,
    balance_cents: i32,
}

/// Every provider an internal send route sends through, faked.
struct Providers {
    twilio: FakeProvider,
    project_twilio: FakeProvider,
    meta: FakeProvider,
    telegram: FakeProvider,
    receiver: FakeProvider,
    slack: FakeProvider,
    teams: FakeProvider,
}

impl Providers {
    async fn start() -> Result<Self, BoxError> {
        Ok(Self {
            twilio: FakeProvider::start(StatusCode::CREATED, r#"{"sid":"SM42"}"#).await?,
            project_twilio: FakeProvider::start(StatusCode::CREATED, r#"{"sid":"SM43"}"#).await?,
            meta: FakeProvider::start(StatusCode::OK, r#"{"messages":[{"id":"wamid.1"}]}"#).await?,
            telegram: FakeProvider::start(
                StatusCode::OK,
                r#"{"ok":true,"result":{"message_id":77}}"#,
            )
            .await?,
            receiver: FakeProvider::start(StatusCode::OK, "{}").await?,
            slack: FakeProvider::start(
                StatusCode::OK,
                r#"{"ok":true,"ts":"1700000001.000200","channel":"C0123"}"#,
            )
            .await?,
            teams: FakeProvider::start(StatusCode::CREATED, r#"{"id":"activity-1"}"#).await?,
        })
    }

    /// How many requests reached every provider.
    fn reached(&self) -> usize {
        [
            &self.twilio,
            &self.project_twilio,
            &self.meta,
            &self.telegram,
            &self.receiver,
            &self.slack,
            &self.teams,
        ]
        .iter()
        .map(|provider| provider.requests().len())
        .sum()
    }
}

/// The router of a server that bills its projects when `billing_enabled`, with one project.
struct Server {
    _database: TestPgDatabase,
    pool: PgPool,
    app: Router,
    project_id: String,
    providers: Providers,
    mail: Arc<RecordingMailTransport>,
    mail_service: Arc<MailService>,
}

#[derive(Debug)]
struct RecordingTransports(Arc<RecordingMailTransport>);

#[async_trait]
impl MailTransport for RecordingTransports {
    fn provider_name(&self) -> &'static str {
        "Recording"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.send_mail(message).await
    }
}

#[async_trait]
impl MailTransports for RecordingTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(RecordingTransports(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(RecordingTransports(Arc::clone(&self.0)))
    }
}

impl Server {
    async fn start(
        billing_enabled: bool,
        settings: ProjectSettings,
    ) -> Result<Option<Self>, BoxError> {
        Self::start_with_costs(
            billing_enabled,
            settings,
            Providers::start().await?,
            costs(),
        )
        .await
    }

    /// [`Self::start`] with `providers` of a test's own.
    async fn start_with(
        billing_enabled: bool,
        settings: ProjectSettings,
        providers: Providers,
    ) -> Result<Option<Self>, BoxError> {
        Self::start_with_costs(billing_enabled, settings, providers, costs()).await
    }

    /// [`Self::start`] with `providers` and messaging `cost_config` of a test's own.
    async fn start_with_costs(
        billing_enabled: bool,
        settings: ProjectSettings,
        providers: Providers,
        cost_config: MessagingCostConfig,
    ) -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mut policy = SsrfPolicy::default();
        policy
            .allowlist
            .push(AllowlistEntry::parse("127.0.0.1").ok_or("allowlist entry")?);
        let mail = Arc::new(RecordingMailTransport::default());
        let mail_service = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(Arc::clone(&service))),
            Arc::new(RecordingTransports(Arc::clone(&mail))),
            read_server_email_environment(&BTreeMap::from(
                [
                    ("GLOBAL_EMAIL_SERVER_TYPE", "sendgrid"),
                    ("GLOBAL_EMAIL_FROM_EMAIL", "noreply@ou.test"),
                    ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
                    ("GLOBAL_EMAIL_SENDGRID_API_KEY", "sendgrid-test-value"),
                ]
                .map(|(name, value)| (name.to_string(), value.to_string())),
            )),
            EmailRenderSettings::default(),
            "https://ou.test/admin".to_string(),
        ));
        let checks = ProjectSendChecks::new(
            pool.clone(),
            Arc::new(PgEmailStore::new(Arc::clone(&service))),
            billing_enabled,
            cost_config,
        )
        .with_mail_service(Arc::clone(&mail_service), "https://oneuptime.example.com");
        let state = NotificationRouterState {
            twilio_public_base_url: "https://oneuptime.example.com".to_owned(),
            twilio_client: Some(Arc::new(TwilioClient::new(
                ACCOUNT_SID,
                "twilio-auth-token",
                "+15550001111",
                Some(providers.twilio.base_url.clone()),
            ))),
            twilio_api_base_url_override: Some(providers.project_twilio.base_url.clone()),
            whatsapp_client: Some(Arc::new(WhatsAppClient::new(&providers.meta.base_url))),
            whatsapp_access_token: Some("EAAG-access-token".to_owned()),
            whatsapp_phone_number_id: Some("1098765432".to_owned()),
            telegram_client: Some(Arc::new(TelegramClient::new(&providers.telegram.base_url))),
            telegram_bot_token: Some("123456:ABC-token".to_owned()),
            webhook_ssrf_policy: policy,
            webhook_retry_delays: [Duration::from_millis(1), Duration::from_millis(1)],
            slack_client: Some(Arc::new(SlackClient::new(
                providers.slack.base_url.clone(),
                false,
            ))),
            slack_bot_token: Some("xoxb-bot-token".to_owned()),
            teams_client: Some(Arc::new(MicrosoftTeamsClient::new(
                MicrosoftTeamsCloud::Commercial,
                false,
            ))),
            teams_bot_token: Some("bot-access-token".to_owned()),
            ..NotificationRouterState::with_whatsapp_statuses(Arc::new(PgWhatsAppStatusStore::new(
                pool.clone(),
            )))
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None)
        .with_project_send_checks(checks);
        let project_id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "Project" (
                   "_id", "name", "slug", "isBlocked", "enableSmsNotifications",
                   "enableCallNotifications", "enableWhatsAppNotifications",
                   "enableTelegramNotifications", "smsOrCallCurrentBalanceInUSDCents", "version"
               ) VALUES ($1::uuid, 'Acme', $1, $2, $3, $3, $3, $3, $4, 1)"#,
        )
        .bind(&project_id)
        .bind(settings.is_blocked)
        .bind(settings.channels_on)
        .bind(settings.balance_cents)
        .execute(&pool)
        .await?;
        Ok(Some(Self {
            _database: database,
            pool,
            app: router(state),
            project_id,
            providers,
            mail,
            mail_service,
        }))
    }

    async fn seed_owner(&self, email: &str) -> Result<(), BoxError> {
        let project_uuid = Uuid::parse_str(&self.project_id)?;
        let (user, team) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, 'Olivia Owner', $2, $3)"#,
        )
        .bind(user)
        .bind(email)
        .bind(user.to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Owners', $3)"#,
        )
        .bind(team)
        .bind(project_uuid)
        .bind(team.to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(team)
        .bind(user)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission",
                   "isBlockPermission", "scope")
               VALUES ($1, 1, $2, $3, 'ProjectOwner', FALSE, 'All')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(team)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn post(&self, path: &str, body: Value) -> Result<(StatusCode, Value), BoxError> {
        let mut body = body;
        body["projectId"] = json!(self.project_id);
        let reply = post_json(&self.app, path, &body).await?;
        let answer = if reply.body.is_empty() {
            Value::Null
        } else {
            reply.json()?
        };
        Ok((reply.status, answer))
    }

    async fn sms(&self, body: Value) -> Result<(StatusCode, Value), BoxError> {
        self.post("/sms/send", body).await
    }

    async fn call(&self) -> Result<(StatusCode, Value), BoxError> {
        self.post(
            "/call/make-call",
            json!({ "to": TO, "steps": [{ "type": "say", "message": "Checkout API is down" }] }),
        )
        .await
    }

    async fn whatsapp(&self) -> Result<(StatusCode, Value), BoxError> {
        self.post(
            "/whatsapp/send",
            json!({ "to": TO, "template_name": "oneuptime_alert", "template_text": "Alert" }),
        )
        .await
    }

    async fn telegram(&self) -> Result<(StatusCode, Value), BoxError> {
        self.post(
            "/telegram/send",
            json!({ "chat_id": "-1001", "text": "Checkout API is down" }),
        )
        .await
    }

    /// The project's SMS logs, oldest first: status, why, and what each cost.
    async fn sms_logs(&self) -> Result<Vec<(String, Option<String>, Option<i32>)>, BoxError> {
        Ok(sqlx::query_as(
            r#"SELECT "status", "statusMessage", "smsCostInUSDCents" FROM "SmsLog"
               WHERE "projectId" = $1::uuid ORDER BY "createdAt", "_id""#,
        )
        .bind(&self.project_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The project's call logs, oldest first: status, why, and what each cost.
    async fn call_logs(&self) -> Result<Vec<(String, Option<String>, Option<i32>)>, BoxError> {
        Ok(sqlx::query_as(
            r#"SELECT "status", "statusMessage", "callCostInUSDCents" FROM "CallLog"
               WHERE "projectId" = $1::uuid ORDER BY "createdAt", "_id""#,
        )
        .bind(&self.project_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The project's Telegram logs, oldest first: status, why, and what each cost.
    async fn telegram_logs(&self) -> Result<Vec<(String, Option<String>, Option<i32>)>, BoxError> {
        Ok(sqlx::query_as(
            r#"SELECT "status", "statusMessage", "telegramCostInUSDCents" FROM "TelegramLog"
               WHERE "projectId" = $1::uuid ORDER BY "createdAt", "_id""#,
        )
        .bind(&self.project_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The project's WhatsApp logs, oldest first: status, why, and what each cost.
    async fn whatsapp_logs(&self) -> Result<Vec<(String, Option<String>, Option<i32>)>, BoxError> {
        Ok(sqlx::query_as(
            r#"SELECT "status", "statusMessage", "whatsAppCostInUSDCents" FROM "WhatsAppLog"
               WHERE "projectId" = $1::uuid ORDER BY "createdAt", "_id""#,
        )
        .bind(&self.project_id)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn balance(&self) -> Result<i32, BoxError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "smsOrCallCurrentBalanceInUSDCents" FROM "Project" WHERE "_id" = $1::uuid"#,
        )
        .bind(&self.project_id)
        .fetch_one(&self.pool)
        .await?)
    }
}

/// What the log says of an SMS that Twilio took and calls `sid`, until it reports on it.
fn sms_on_its_way(sid: &str, cost_cents: i32) -> (String, Option<String>, Option<i32>) {
    let taken = format!("Message ID: {sid}");
    ("Sending".to_owned(), Some(taken), Some(cost_cents))
}

/// What a refusal says.
fn error_of(answer: &Value) -> &str {
    answer["error"].as_str().unwrap_or_default()
}

/// A project a master admin blocked sends nothing through any internal send route: each answers
/// `403` with why, in the words of Node's `BlockedProjectNotifications`, writes no log, reaches
/// no provider, and counts the message as not sent - on the server's settings for a text, call,
/// WhatsApp or Telegram message or a webhook, on the project's workspace connection for Slack
/// and Microsoft Teams, as Node counted each.
#[tokio::test]
async fn a_blocked_project_sends_nothing_through_any_route() -> TestResult {
    let Some(ledger) = OwnLedger::install().await? else {
        return Ok(());
    };
    let Some(server) = Server::start(
        true,
        ProjectSettings {
            is_blocked: true,
            channels_on: true,
            balance_cents: 500,
        },
    )
    .await?
    else {
        return Ok(());
    };
    let receiver = format!("{}/hook", server.providers.receiver.base_url);
    let teams = server.providers.teams.base_url.clone();
    let refusals = [
        (
            "/sms/send",
            json!({ "to": TO, "message": "Checkout API is down" }),
            "SMS",
        ),
        (
            "/call/make-call",
            json!({ "to": TO, "steps": [{ "type": "say", "message": "Down" }] }),
            "Call",
        ),
        (
            "/whatsapp/send",
            json!({ "to": TO, "template_name": "oneuptime_alert", "template_text": "Alert" }),
            "WhatsApp message",
        ),
        (
            "/telegram/send",
            json!({ "chat_id": "-1001", "text": "Down" }),
            "Telegram message",
        ),
        (
            "/webhook/send",
            json!({ "url": receiver, "payload": { "incident": "INC-7" } }),
            "Webhook",
        ),
        (
            "/api/slack/send",
            json!({ "channel": "C0123", "title": "Incident #7", "markdown": "Down" }),
            "Workspace message",
        ),
        (
            "/api/microsoft-teams/send",
            json!({
                "service_url": teams,
                "conversation_id": "19:incident-room@thread.tacv2",
                "title": "Incident #7",
                "markdown": "Down"
            }),
            "Workspace message",
        ),
    ];
    for (path, body, channel) in refusals {
        let (status, answer) = server.post(path, body).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {answer}");
        assert_eq!(
            error_of(&answer),
            format!("{channel} not sent: {BLOCKED}"),
            "{path}"
        );
    }

    assert_eq!(server.providers.reached(), 0, "nothing reached a provider");
    assert!(server.sms_logs().await?.is_empty());
    assert!(server.call_logs().await?.is_empty());
    assert_eq!(server.balance().await?, 500, "nothing was paid for");
    let read = ledger.counted(7).await?;
    assert_eq!(
        counted_fields(&read),
        vec![
            ("call|server|0|not_sent|".to_string(), 1),
            ("microsoft_teams|project|0|not_sent|".to_string(), 1),
            ("slack|project|0|not_sent|".to_string(), 1),
            ("sms|server|0|not_sent|".to_string(), 1),
            ("telegram|server|0|not_sent|".to_string(), 1),
            ("webhook|server|0|not_sent|".to_string(), 1),
            ("whatsapp|server|0|not_sent|".to_string(), 1),
        ]
    );
    Ok(())
}

/// A project with its SMS, calls, WhatsApp and Telegram turned off sends none through the
/// routes: an SMS and a call are logged with why, nothing reaches a provider, each is counted
/// as not sent, and each is answered as Node answered it - `{}`, or for an SMS posted with
/// `failIfNotSent: true` a `400` that says why.
#[tokio::test]
async fn a_channel_the_project_turned_off_sends_nothing() -> TestResult {
    let Some(ledger) = OwnLedger::install().await? else {
        return Ok(());
    };
    let Some(server) = Server::start(
        false,
        ProjectSettings {
            is_blocked: false,
            channels_on: false,
            balance_cents: 500,
        },
    )
    .await?
    else {
        return Ok(());
    };

    let quiet = server
        .sms(json!({ "to": TO, "message": "Checkout API is down" }))
        .await?;
    assert_eq!(quiet, (StatusCode::OK, json!({})));
    let told = server
        .sms(json!({ "to": TO, "message": "Checkout API is down", "failIfNotSent": true }))
        .await?;
    assert_eq!(told.0, StatusCode::BAD_REQUEST);
    assert_eq!(error_of(&told.1), format!("SMS not sent: {SMS_OFF}"));
    assert_eq!(server.call().await?, (StatusCode::OK, json!({})));
    assert_eq!(server.whatsapp().await?, (StatusCode::OK, json!({})));
    assert_eq!(server.telegram().await?, (StatusCode::OK, json!({})));

    assert_eq!(server.providers.reached(), 0, "nothing reached a provider");
    let off = Some(SMS_OFF.to_string());
    assert_eq!(
        server.sms_logs().await?,
        vec![
            ("Error".to_string(), off.clone(), Some(0)),
            ("Error".to_string(), off, Some(0)),
        ]
    );
    assert_eq!(
        server.call_logs().await?,
        vec![("Error".to_string(), Some(CALLS_OFF.to_string()), Some(0))]
    );
    // The WhatsApp and Telegram messages are logged too, with why (Node's services).
    for (logs, channel) in [
        (server.whatsapp_logs().await?, "WhatsApp"),
        (server.telegram_logs().await?, "Telegram"),
    ] {
        assert_eq!(logs.len(), 1, "{channel}: {logs:?}");
        assert_eq!(logs[0].0, "Error", "{channel}");
        assert!(
            logs[0]
                .1
                .as_deref()
                .is_some_and(|why| why.starts_with(&format!("{channel} is off in this project."))),
            "{channel}: {logs:?}"
        );
        assert_eq!(logs[0].2, Some(0), "{channel}");
    }
    let read = ledger.counted(5).await?;
    assert_eq!(
        counted_fields(&read),
        vec![
            ("call|server|0|not_sent|".to_string(), 1),
            ("sms|server|0|not_sent|".to_string(), 2),
            ("telegram|server|0|not_sent|".to_string(), 1),
            ("whatsapp|server|0|not_sent|".to_string(), 1),
        ]
    );
    Ok(())
}

/// Where the server bills, a project whose balance is used up sends nothing on the server's
/// account - no SMS, call, WhatsApp or Telegram message, each counted as not sent and the SMS
/// and call logged as Low Balance - while an SMS on the project's own Twilio account, which its
/// balance does not pay for, goes out.
#[tokio::test]
async fn an_empty_balance_sends_nothing_on_the_server_s_account() -> TestResult {
    let Some(ledger) = OwnLedger::install().await? else {
        return Ok(());
    };
    let Some(server) = Server::start(
        true,
        ProjectSettings {
            is_blocked: false,
            channels_on: true,
            balance_cents: 0,
        },
    )
    .await?
    else {
        return Ok(());
    };

    assert_eq!(
        server
            .sms(json!({ "to": TO, "message": "Checkout API is down" }))
            .await?,
        (StatusCode::OK, json!({}))
    );
    assert_eq!(server.call().await?, (StatusCode::OK, json!({})));
    assert_eq!(server.whatsapp().await?, (StatusCode::OK, json!({})));
    assert_eq!(server.telegram().await?, (StatusCode::OK, json!({})));
    assert_eq!(server.providers.reached(), 0, "nothing went out");

    // On the project's own Twilio account: never held for the balance, never paid from it.
    let own = server
        .sms(json!({
            "to": TO,
            "message": "Checkout API is down",
            "customTwilioConfig": {
                "accountSid": "ACproject",
                "authToken": "project-token",
                "primaryPhoneNumber": "+15550002222"
            }
        }))
        .await?;
    assert_eq!(own, (StatusCode::OK, json!({})));
    assert_eq!(server.providers.project_twilio.requests().len(), 1);
    assert_eq!(server.providers.twilio.requests().len(), 0);

    let low = Some(USED_UP.to_string());
    assert_eq!(
        server.sms_logs().await?,
        vec![
            ("Low Balance".to_string(), low, Some(0)),
            sms_on_its_way("SM43", 0),
        ]
    );
    assert_eq!(
        server.call_logs().await?,
        vec![(
            "Low Balance".to_string(),
            Some(USED_UP.to_string()),
            Some(0)
        )]
    );
    assert_eq!(server.balance().await?, 0);
    let read = ledger.counted(5).await?;
    assert_eq!(
        counted_fields(&read),
        vec![
            ("call|server|0|not_sent|".to_string(), 1),
            ("sms|project|0|sent|".to_string(), 1),
            ("sms|server|0|not_sent|".to_string(), 1),
            ("telegram|server|0|not_sent|".to_string(), 1),
            ("whatsapp|server|0|not_sent|".to_string(), 1),
        ]
    );
    // The WhatsApp and Telegram messages on the server's account are logged Low Balance too.
    for (logs, channel) in [
        (server.whatsapp_logs().await?, "WhatsApp"),
        (server.telegram_logs().await?, "Telegram"),
    ] {
        assert_eq!(logs.len(), 1, "{channel}: {logs:?}");
        assert_eq!(logs[0].0, "Low Balance", "{channel}");
        assert_eq!(logs[0].1.as_deref(), Some(USED_UP), "{channel}");
        assert_eq!(logs[0].2, Some(0), "{channel}");
    }
    Ok(())
}

/// Where the server bills, each message that went out on the server's account is paid from the
/// project's balance - every segment of an SMS, a minute of a call, a WhatsApp and a Telegram
/// message at their prices - and an SMS's and a call's log keep what it cost; one on the
/// project's own account is not paid for.
#[tokio::test]
async fn a_message_on_the_server_s_account_is_paid_from_the_balance() -> TestResult {
    let Some(server) = Server::start(
        true,
        ProjectSettings {
            is_blocked: false,
            channels_on: true,
            balance_cents: 100,
        },
    )
    .await?
    else {
        return Ok(());
    };

    // 161 characters: two segments, at 5 cents each.
    let (status, _) = server
        .sms(json!({ "to": TO, "message": "a".repeat(161) }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(server.balance().await?, 90);
    assert_eq!(server.call().await?.0, StatusCode::OK);
    assert_eq!(server.balance().await?, 83);
    assert_eq!(server.whatsapp().await?.0, StatusCode::OK);
    assert_eq!(server.balance().await?, 80);
    assert_eq!(server.telegram().await?.0, StatusCode::OK);
    assert_eq!(server.balance().await?, 78);
    let (status, _) = server
        .sms(json!({
            "to": TO,
            "message": "Checkout API is down",
            "customTwilioConfig": {
                "accountSid": "ACproject",
                "authToken": "project-token",
                "primaryPhoneNumber": "+15550002222"
            }
        }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        server.balance().await?,
        78,
        "the project's own account is not paid for"
    );

    assert_eq!(server.providers.twilio.requests().len(), 2);
    assert_eq!(server.providers.meta.requests().len(), 1);
    assert_eq!(server.providers.telegram.requests().len(), 1);
    assert_eq!(
        server.sms_logs().await?,
        vec![sms_on_its_way("SM42", 10), sms_on_its_way("SM43", 0),]
    );
    assert_eq!(
        server.call_logs().await?,
        vec![(
            "Calling".to_string(),
            Some("Call ID: SM42".to_string()),
            Some(7)
        )]
    );
    // The Telegram message is logged sent, by Telegram's id, at its cost.
    assert_eq!(
        server.telegram_logs().await?,
        vec![(
            "Sent".to_string(),
            Some("Message ID: 77".to_string()),
            Some(2)
        )]
    );
    Ok(())
}

/// A message starts the workflows that wait for its log once, when the log says what became of
/// it and what it cost: also one the balance could not pay for (#17122).
#[tokio::test]
async fn a_message_starts_the_workflows_of_its_log_once_it_says_how_it_ended() -> TestResult {
    let settings = ProjectSettings {
        is_blocked: false,
        channels_on: true,
        balance_cents: 100,
    };
    let Some(server) = Server::start(true, settings).await? else {
        return Ok(());
    };
    let told = ToldWorkflows::install(&server.pool);
    let text = json!({ "to": TO, "message": "Checkout API is down" });
    for balance in [100, 0] {
        sqlx::query(r#"UPDATE "Project" SET "smsOrCallCurrentBalanceInUSDCents" = $1"#)
            .bind(balance)
            .execute(&server.pool)
            .await?;
        assert_eq!(server.sms(text.clone()).await?.0, StatusCode::OK);
        assert_eq!(server.call().await?.0, StatusCode::OK);
        assert_eq!(server.whatsapp().await?.0, StatusCode::OK);
        assert_eq!(server.telegram().await?.0, StatusCode::OK);
        let url = format!("{}/hook", server.providers.receiver.base_url);
        let hook = json!({ "url": url, "payload": { "incident": "INC-7" } });
        assert_eq!(server.post("/webhook/send", hook).await?.0, StatusCode::OK);
    }
    for (log, cost) in [
        ("SmsLog", "smsCostInUSDCents"),
        ("CallLog", "callCostInUSDCents"),
        ("WhatsAppLog", "whatsAppCostInUSDCents"),
        ("TelegramLog", "telegramCostInUSDCents"),
        ("WebhookLog", "attempts"),
    ] {
        let sql = format!(
            r#"SELECT jsonb_build_array("_id", "status", "statusMessage", "{cost}") FROM "{log}"
               ORDER BY "createdAt", "_id""#
        );
        let logged: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&server.pool)
            .await?;
        assert_eq!(logged.len(), 2, "{log}: {logged:?}");
        let handed: Vec<Value> = (told.rows_created(log).iter())
            .map(|row| json!([row["_id"], row["status"], row["statusMessage"], row[cost]]))
            .collect();
        assert_eq!(handed, logged, "{log}");
    }
    Ok(())
}

/// A server that does not bill pays nothing from a project's balance, and holds nothing back
/// for it: an empty balance sends as before.
#[tokio::test]
async fn a_server_that_does_not_bill_neither_holds_nor_charges() -> TestResult {
    let Some(server) = Server::start(
        false,
        ProjectSettings {
            is_blocked: false,
            channels_on: true,
            balance_cents: 0,
        },
    )
    .await?
    else {
        return Ok(());
    };

    let (status, _) = server
        .sms(json!({ "to": TO, "message": "Checkout API is down" }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(server.call().await?.0, StatusCode::OK);
    assert_eq!(server.whatsapp().await?.0, StatusCode::OK);
    assert_eq!(server.telegram().await?.0, StatusCode::OK);
    assert_eq!(server.providers.twilio.requests().len(), 2);
    assert_eq!(server.providers.meta.requests().len(), 1);
    assert_eq!(server.providers.telegram.requests().len(), 1);
    assert_eq!(server.balance().await?, 0);
    assert_eq!(server.sms_logs().await?, vec![sms_on_its_way("SM42", 0)]);
    Ok(())
}

/// A WhatsApp or Telegram message the provider refuses is logged as an error with why, as Node's
/// `WhatsAppService` and `TelegramService` logged it, and so is one the server has no bot or
/// account to send with. An answer longer than the log has room for is cut (#20949).
#[tokio::test]
async fn a_message_the_provider_refuses_or_none_could_send_is_logged() -> TestResult {
    let at_length = "Add the recipient to the list and try again. ".repeat(20);
    let of_meta = json!({ "error": {
        "message": "(#131030) Recipient phone number not in allowed list",
        "code": 131030,
        "error_data": { "details": at_length },
    }});
    let of_telegram = json!({
        "ok": false,
        "error_code": 400,
        "description": format!("Bad Request: chat not found. {at_length}"),
    });
    let mut providers = Providers::start().await?;
    providers.meta = FakeProvider::start(StatusCode::BAD_REQUEST, &of_meta.to_string()).await?;
    providers.telegram =
        FakeProvider::start(StatusCode::BAD_REQUEST, &of_telegram.to_string()).await?;
    let Some(server) = Server::start_with(
        false,
        ProjectSettings {
            is_blocked: false,
            channels_on: true,
            balance_cents: 500,
        },
        providers,
    )
    .await?
    else {
        return Ok(());
    };
    let (status, _) = server.whatsapp().await?;
    assert!(!status.is_success(), "{status}");
    let (status, _) = server.telegram().await?;
    assert!(!status.is_success(), "{status}");
    for (logs, channel, said) in [
        (server.whatsapp_logs().await?, "WhatsApp", "131030"),
        (server.telegram_logs().await?, "Telegram", "chat not found"),
    ] {
        assert_eq!(logs.len(), 1, "{channel}: {logs:?}");
        assert_eq!(logs[0].0, "Error", "{channel}");
        let why = logs[0].1.as_deref().unwrap_or_default();
        assert!(why.contains(said), "{channel}: {why}");
        assert!(why.ends_with('…'), "{channel}: {why}");
    }
    Ok(())
}

/// Regression (#15935): where the server bills, an SMS, call or WhatsApp message whose configured
/// cost is `0` cents (unset) is still held back as Low Balance when the project's balance is `0`
/// or negative, and the project's owners are emailed once. Telegram keeps Node's
/// `shouldChargeForMessage && messageCostInUSDCents > 0` check so a zero-cost Telegram message is
/// not held back on an empty balance, while the gate itself holds back every channel when
/// `should_charge` is true on a zero or negative balance.
#[tokio::test]
async fn a_billed_zero_cost_message_on_empty_or_negative_balance_is_held_back() -> TestResult {
    let Some(server) = Server::start_with_costs(
        true,
        ProjectSettings {
            is_blocked: false,
            channels_on: true,
            balance_cents: 0,
        },
        Providers::start().await?,
        MessagingCostConfig::default(),
    )
    .await?
    else {
        return Ok(());
    };
    server.seed_owner("owner@acme.test").await?;

    assert_eq!(
        server
            .sms(json!({ "to": TO, "message": "Checkout API is down" }))
            .await?,
        (StatusCode::OK, json!({}))
    );
    assert_eq!(server.call().await?, (StatusCode::OK, json!({})));
    assert_eq!(server.whatsapp().await?, (StatusCode::OK, json!({})));
    // Telegram with cost 0 matches Node TelegramService.ts:373 and is not gated on balance.
    assert_eq!(server.telegram().await?, (StatusCode::OK, json!({})));

    assert_eq!(server.providers.twilio.requests().len(), 0);
    assert_eq!(server.providers.meta.requests().len(), 0);
    assert_eq!(server.providers.telegram.requests().len(), 1);

    assert_eq!(
        server.sms_logs().await?,
        vec![(
            "Low Balance".to_string(),
            Some(USED_UP.to_string()),
            Some(0),
        )]
    );
    assert_eq!(
        server.call_logs().await?,
        vec![(
            "Low Balance".to_string(),
            Some(USED_UP.to_string()),
            Some(0),
        )]
    );
    let whatsapp_logs = server.whatsapp_logs().await?;
    assert_eq!(whatsapp_logs.len(), 1, "{whatsapp_logs:?}");
    assert_eq!(whatsapp_logs[0].0, "Low Balance");
    assert_eq!(whatsapp_logs[0].2, Some(0));

    let owner_emails = server.mail.sent();
    assert_eq!(
        owner_emails.len(),
        1,
        "owners emailed once: {owner_emails:?}"
    );
    assert_eq!(owner_emails[0].to, "owner@acme.test");
    assert_eq!(owner_emails[0].subject, "Low SMS and Call Balance for Acme");
    let notified: bool = sqlx::query_scalar(
        r#"SELECT "lowCallAndSMSBalanceNotificationSentToOwners" FROM "Project" WHERE "_id" = $1::uuid"#,
    )
    .bind(&server.project_id)
    .fetch_one(&server.pool)
    .await?;
    assert!(notified);

    // Direct gate check on negative balance and zero balance with cost_cents = 0, and allowed once
    // balance is positive.
    let project_uuid = Uuid::parse_str(&server.project_id)?;
    sqlx::query(
        r#"UPDATE "Project" SET "smsOrCallCurrentBalanceInUSDCents" = -5 WHERE "_id" = $1"#,
    )
    .bind(project_uuid)
    .execute(&server.pool)
    .await?;
    for channel in [
        PaidMessagingChannel::Sms,
        PaidMessagingChannel::Call,
        PaidMessagingChannel::WhatsApp,
        PaidMessagingChannel::Telegram,
    ] {
        let message = MessageForProject {
            channel,
            cost_cents: 0,
            should_charge: true,
            to: TO,
            said: None,
        };
        let outcome = check_project_channel_gate_with_notice(
            &server.pool,
            project_uuid,
            &message,
            None,
            "https://oneuptime.example.com",
        )
        .await?;
        assert_eq!(
            outcome,
            ChannelGateOutcome::LowBalance {
                current_cents: -5,
                required_cents: 0,
            },
            "{channel:?}"
        );
    }

    // With a positive balance, zero-cost messages go out and leave the balance untouched.
    sqlx::query(r#"UPDATE "Project" SET "smsOrCallCurrentBalanceInUSDCents" = 1 WHERE "_id" = $1"#)
        .bind(project_uuid)
        .execute(&server.pool)
        .await?;
    assert_eq!(
        server
            .sms(json!({ "to": TO, "message": "Checkout API recovered" }))
            .await?,
        (StatusCode::OK, json!({}))
    );
    assert_eq!(server.call().await?, (StatusCode::OK, json!({})));
    assert_eq!(server.whatsapp().await?, (StatusCode::OK, json!({})));
    assert_eq!(server.providers.twilio.requests().len(), 2);
    assert_eq!(server.providers.meta.requests().len(), 1);
    assert_eq!(server.balance().await?, 1);
    Ok(())
}

impl Server {
    /// The owners' next email about a message that is not sent, past the one they got already:
    /// they are told once until something changes.
    async fn tell_owners_again(&self) -> Result<(), BoxError> {
        for forgotten in [
            r#"DELETE FROM "ou_channels_off_told" WHERE "project_id" = $1::uuid"#,
            r#"UPDATE "Project" SET "lowCallAndSMSBalanceNotificationSentToOwners" = FALSE
               WHERE "_id" = $1::uuid"#,
        ] {
            sqlx::query(forgotten)
                .bind(&self.project_id)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// Somebody switches `channel` on or off, as the project's hooks are told of it.
    async fn switch(&self, channel: PaidMessagingChannel, is_on: bool) -> Result<(), BoxError> {
        let switch = channel.project_flag_column();
        let switched = format!(r#"UPDATE "Project" SET "{switch}" = $2 WHERE "_id" = $1::uuid"#);
        sqlx::query(sqlx::AssertSqlSafe(switched))
            .bind(&self.project_id)
            .bind(is_on)
            .execute(&self.pool)
            .await?;
        channels_switched(&self.pool, &[Uuid::parse_str(&self.project_id)?]).await?;
        Ok(())
    }

    /// The subjects of the emails that went out, oldest first.
    fn told(&self) -> Vec<String> {
        let sent = self.mail.sent();
        sent.iter().map(|email| email.subject.clone()).collect()
    }

    /// The last email that went out, as it was written: its subject and its HTML.
    fn last_email(&self) -> Result<(String, String), BoxError> {
        let sent = self.mail.sent();
        let email = sent.last().ok_or("no email went out")?;
        Ok((email.subject.clone(), email.html.clone()))
    }

    /// The page the owners are sent to.
    fn channels_page(&self) -> String {
        let project = &self.project_id;
        format!("https://oneuptime.example.com/dashboard/{project}/settings/notification-settings")
    }
}

/// The owners of a project with a channel off are told once which message was not sent - to
/// whom, and what it said, as text whatever is in it - and where to turn the channel on, with a
/// link to that page. A code stays out of the email as it stays out of the log, a call is told
/// by whom it was to reach, and a Telegram message by neither its chat nor its text.
#[tokio::test]
async fn owners_are_told_which_message_a_channel_that_is_off_held_back() -> TestResult {
    let settings = ProjectSettings {
        is_blocked: false,
        channels_on: false,
        balance_cents: 500,
    };
    let Some(server) = Server::start(false, settings).await? else {
        return Ok(());
    };
    server.seed_owner("owner@acme.example.com").await?;
    sqlx::query(r#"UPDATE "Project" SET "name" = 'Acme <b>Ops</b> & Co' WHERE "_id" = $1::uuid"#)
        .bind(&server.project_id)
        .execute(&server.pool)
        .await?;

    for _ in 0..2 {
        server
            .sms(json!({ "to": TO, "message": "Checkout is <i>down</i> & slow" }))
            .await?;
    }
    assert_eq!(server.mail.sent().len(), 1, "told once");
    let (subject, html) = server.last_email()?;
    assert_eq!(
        subject,
        "SMS notifications not enabled for Acme <b>Ops</b> & Co"
    );
    let page = server.channels_page();
    for said in [
        "SMS notifications not enabled for Acme &lt;b&gt;Ops&lt;/b&gt; &amp; Co",
        "We tried to send an SMS to +15557654321 with message:",
        "Checkout is &lt;i&gt;down&lt;/i&gt; &amp; slow",
        "This SMS was not sent. SMS is off in this project. If it should be on, turn it on in Project Settings &gt; Notifications &gt; Notification Channels.",
        &format!(r#"<a href="{page}">{page}</a>"#),
    ] {
        assert!(html.contains(said), "{said} is missing in {html}");
    }
    assert!(!html.contains("<b>Ops</b>") && !html.contains("<i>down</i>"));

    server.tell_owners_again().await?;
    server
        .sms(json!({ "to": TO, "message": "Your code is 482913", "isSensitive": true }))
        .await?;
    let (_, html) = server.last_email()?;
    assert!(html.contains("This message is sensitive and is not logged"));
    assert!(!html.contains("482913"), "{html}");

    server.tell_owners_again().await?;
    server.call().await?;
    let (_, html) = server.last_email()?;
    for said in [
        "We tried to make a call to +15557654321.",
        "This call was not made. Phone calls are off in this project. If they should be on, turn them on in Project Settings &gt; Notifications &gt; Notification Channels.",
        &page,
    ] {
        assert!(html.contains(said), "{said} is missing in {html}");
    }
    assert!(!html.contains("Checkout API"), "{html}");

    server.tell_owners_again().await?;
    server.whatsapp().await?;
    let (_, html) = server.last_email()?;
    for said in [
        "We tried to send a WhatsApp message to +15557654321 with message:",
        "This WhatsApp message was not sent. WhatsApp is off in this project.",
    ] {
        assert!(html.contains(said), "{said} is missing in {html}");
    }

    server.tell_owners_again().await?;
    server.telegram().await?;
    let (subject, html) = server.last_email()?;
    assert!(subject.starts_with("Telegram notifications not enabled for "));
    assert!(html.contains("A Telegram notification was not sent. Telegram is off in this project."));
    assert!(!html.contains("Checkout API") && !html.contains("-1001"));
    assert_eq!(server.mail.sent().len(), 5);
    Ok(())
}

/// A channel that is off is told of once while it stays off, whatever is sent and paid on the
/// others; each channel for itself; and again the next time it is off, once somebody switched it
/// on (#18245). What a project of a server that bills pays for its messages changes none of it.
#[tokio::test]
async fn owners_hear_once_of_each_channel_each_time_it_is_off() -> TestResult {
    let settings = ProjectSettings {
        is_blocked: false,
        channels_on: true,
        balance_cents: 500,
    };
    let Some(server) = Server::start(true, settings).await? else {
        return Ok(());
    };
    server.seed_owner("owner@acme.example.com").await?;
    let page = || async {
        server
            .sms(json!({ "to": TO, "message": "Checkout API is down" }))
            .await?;
        server.call().await?;
        TestResult::Ok(())
    };

    server.switch(PaidMessagingChannel::Sms, false).await?;
    for _ in 0..2 {
        page().await?;
    }
    let mut expected = vec!["SMS notifications not enabled for Acme"];
    assert_eq!(server.told(), expected);
    // The calls went out, and were paid for.
    assert_eq!(server.providers.twilio.requests().len(), 2);
    assert_eq!(server.balance().await?, 486);

    server.switch(PaidMessagingChannel::Call, false).await?;
    for _ in 0..2 {
        page().await?;
    }
    expected.push("Call notifications not enabled for Acme");
    assert_eq!(server.told(), expected);

    server.switch(PaidMessagingChannel::Sms, true).await?;
    page().await?;
    assert_eq!(server.told(), expected, "calls are off as they were");
    server.switch(PaidMessagingChannel::Sms, false).await?;
    for _ in 0..2 {
        page().await?;
    }
    expected.push("SMS notifications not enabled for Acme");
    assert_eq!(server.told(), expected);

    // And of a balance that is used up once until somebody adds to it.
    server.switch(PaidMessagingChannel::Sms, true).await?;
    server.switch(PaidMessagingChannel::Call, true).await?;
    sqlx::query(r#"UPDATE "Project" SET "smsOrCallCurrentBalanceInUSDCents" = 0"#)
        .execute(&server.pool)
        .await?;
    for _ in 0..2 {
        page().await?;
    }
    expected.push("Low SMS and Call Balance for Acme");
    assert_eq!(server.told(), expected);
    Ok(())
}

/// Where the server bills, the owners of a project whose balance does not pay for a message are
/// told how much is left beside what it costs, or that nothing is, and where to add to it - by
/// its name alone from a server that has no address to link to. The log says the same, and who
/// can add to it.
#[tokio::test]
async fn owners_are_told_what_the_balance_lacks_and_where_to_add_to_it() -> TestResult {
    let settings = ProjectSettings {
        is_blocked: false,
        channels_on: true,
        balance_cents: 3,
    };
    let Some(server) = Server::start(true, settings).await? else {
        return Ok(());
    };
    server.seed_owner("owner@acme.example.com").await?;

    server
        .sms(json!({ "to": TO, "message": "Checkout API is down" }))
        .await?;
    let (subject, html) = server.last_email()?;
    assert_eq!(subject, "Low SMS and Call Balance for Acme");
    let page = server.channels_page();
    let add = "Add balance in Project Settings &gt; Notifications &gt; Notification Channels, or turn on Auto Recharge there so it does not run out.";
    for said in [
        "We tried to send an SMS to +15557654321 with message:",
        "Checkout API is down",
        &format!("This SMS was not sent. This project&#x27;s balance (0.03\u{A0}USD) is less than this SMS costs (0.05\u{A0}USD). {add}"),
        &format!(r#"<a href="{page}">{page}</a>"#),
    ] {
        assert!(html.contains(said), "{said} is missing in {html}");
    }
    let logs = server.sms_logs().await?;
    assert_eq!(logs.len(), 1);
    assert_eq!(
        logs[0].1.as_deref(),
        Some("This project's balance (0.03\u{A0}USD) is less than this SMS costs (0.05\u{A0}USD). A Project Owner or someone with Manage Billing can add balance in Project Settings > Notifications > Notification Channels.")
    );

    sqlx::query(r#"UPDATE "Project" SET "smsOrCallCurrentBalanceInUSDCents" = 0"#)
        .execute(&server.pool)
        .await?;
    server.tell_owners_again().await?;
    let message = MessageForProject {
        channel: PaidMessagingChannel::WhatsApp,
        cost_cents: 3,
        should_charge: true,
        to: TO,
        said: Some("Checkout API is down"),
    };
    let project = Uuid::parse_str(&server.project_id)?;
    let mail = Some(&server.mail_service);
    check_project_channel_gate_with_notice(&server.pool, project, &message, mail, "").await?;
    let (subject, html) = server.last_email()?;
    assert_eq!(subject, "Low WhatsApp message balance for Acme");
    let said = format!(
        "This WhatsApp message was not sent. This project&#x27;s balance is used up. {add}"
    );
    assert!(html.contains(&said), "{said} is missing in {html}");
    assert!(!html.contains("settings/notification-settings"), "{html}");
    assert_eq!(server.mail.sent().len(), 2);
    Ok(())
}
