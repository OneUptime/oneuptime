//! What a project's owners are told of a message that was held back, as its channel is off in the
//! project (#18245) or the project's balance does not pay for it (#15518), against a real
//! PostgreSQL.
use crate::router_support::{BoxError, RecordingMailTransport};
use async_trait::async_trait;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    read_server_email_environment, EmailServer, SendGridConfig,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::project_messaging::{
    channels_switched, check_project_channel_gate_with_notice, pay_for_message, ChannelGateOutcome,
    MessageForProject, PaidMessagingChannel,
};
use ou_testkit::TestPgDatabase;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), BoxError>;

const TO: &str = "+15557654321";
const SERVER: &str = "https://oneuptime.example.com";

/// A message on `channel` that costs the project `cost_cents`, and whose log keeps `said`.
fn message(
    channel: PaidMessagingChannel,
    cost_cents: i32,
    said: Option<&str>,
) -> MessageForProject<'_> {
    MessageForProject {
        channel,
        cost_cents,
        should_charge: true,
        to: TO,
        said,
    }
}

fn sms(said: &str) -> MessageForProject<'_> {
    message(PaidMessagingChannel::Sms, 5, Some(said))
}

fn call() -> MessageForProject<'static> {
    message(PaidMessagingChannel::Call, 7, None)
}

/// A server that bills its projects, with one project.
struct Server {
    _database: TestPgDatabase,
    pool: PgPool,
    project_id: Uuid,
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
    /// With one owner in its project, whose channels are all on, or all off.
    async fn start(channels_on: bool, balance_cents: i32) -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mail = Arc::new(RecordingMailTransport::default());
        let mail_service = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(service)),
            Arc::new(RecordingTransports(Arc::clone(&mail))),
            read_server_email_environment(&BTreeMap::from(
                [
                    ("GLOBAL_EMAIL_SERVER_TYPE", "sendgrid"),
                    ("GLOBAL_EMAIL_FROM_EMAIL", "noreply@ou.example.com"),
                    ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
                    ("GLOBAL_EMAIL_SENDGRID_API_KEY", "sendgrid-test-value"),
                ]
                .map(|(name, value)| (name.to_string(), value.to_string())),
            )),
            EmailRenderSettings::default(),
            "https://ou.example.com/admin".to_string(),
        ));
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (
                   "_id", "name", "slug", "enableSmsNotifications", "enableCallNotifications",
                   "enableWhatsAppNotifications", "enableTelegramNotifications",
                   "smsOrCallCurrentBalanceInUSDCents", "version"
               ) VALUES ($1, 'Acme', 'acme', $2, $2, $2, $2, $3, 1)"#,
        )
        .bind(project_id)
        .bind(channels_on)
        .bind(balance_cents)
        .execute(&pool)
        .await?;
        let server = Self {
            _database: database,
            pool,
            project_id,
            mail,
            mail_service,
        };
        server.seed_owner("owner@acme.example.com").await?;
        Ok(Some(server))
    }

    async fn seed_owner(&self, email: &str) -> Result<(), BoxError> {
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
        .bind(self.project_id)
        .bind(team.to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project_id)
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
        .bind(self.project_id)
        .bind(team)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Sends `message` and pays for it, unless it is held back.
    async fn send(&self, message: &MessageForProject<'_>) -> Result<ChannelGateOutcome, BoxError> {
        let (pool, project, mail) = (&self.pool, self.project_id, Some(&self.mail_service));
        let outcome =
            check_project_channel_gate_with_notice(pool, project, message, mail, SERVER).await?;
        if outcome == ChannelGateOutcome::Allowed {
            pay_for_message(pool, project, message.cost_cents).await?;
        }
        Ok(outcome)
    }

    async fn balance(&self) -> Result<i32, BoxError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "smsOrCallCurrentBalanceInUSDCents" FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(self.project_id)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn set_balance(&self, cents: i32) -> Result<(), BoxError> {
        sqlx::query(
            r#"UPDATE "Project" SET "smsOrCallCurrentBalanceInUSDCents" = $2 WHERE "_id" = $1"#,
        )
        .bind(self.project_id)
        .bind(cents)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Somebody switches `channel` on or off, as the project's hooks are told of it.
    async fn switch(&self, channel: PaidMessagingChannel, is_on: bool) -> Result<(), BoxError> {
        let switch = channel.project_flag_column();
        let switched = format!(r#"UPDATE "Project" SET "{switch}" = $2 WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(switched))
            .bind(self.project_id)
            .bind(is_on)
            .execute(&self.pool)
            .await?;
        channels_switched(&self.pool, &[self.project_id]).await?;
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
        let project = self.project_id;
        format!("{SERVER}/dashboard/{project}/settings/notification-settings")
    }
}

/// The owners of a project with a channel off are told once which message was not sent - to
/// whom, and what it said, as text whatever is in it - and where to turn the channel on, with a
/// link to that page. A call is told by whom it was to reach, and a Telegram message by neither
/// its chat nor its text.
#[tokio::test]
async fn owners_are_told_which_message_a_channel_that_is_off_held_back() -> TestResult {
    let Some(server) = Server::start(false, 500).await? else {
        return Ok(());
    };
    sqlx::query(r#"UPDATE "Project" SET "name" = 'Acme <b>Ops</b> & Co' WHERE "_id" = $1"#)
        .bind(server.project_id)
        .execute(&server.pool)
        .await?;

    for _ in 0..2 {
        server.send(&sms("Checkout is <i>down</i> & slow")).await?;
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

    server.send(&call()).await?;
    let (_, html) = server.last_email()?;
    for said in [
        "We tried to make a call to +15557654321.",
        "This call was not made. Phone calls are off in this project. If they should be on, turn them on in Project Settings &gt; Notifications &gt; Notification Channels.",
        &page,
    ] {
        assert!(html.contains(said), "{said} is missing in {html}");
    }

    let said = Some("Checkout API is down");
    server
        .send(&message(PaidMessagingChannel::WhatsApp, 3, said))
        .await?;
    let (_, html) = server.last_email()?;
    for said in [
        "We tried to send a WhatsApp message to +15557654321 with message:",
        "This WhatsApp message was not sent. WhatsApp is off in this project.",
    ] {
        assert!(html.contains(said), "{said} is missing in {html}");
    }

    let to_a_chat = MessageForProject {
        to: "-1001",
        ..message(PaidMessagingChannel::Telegram, 2, said)
    };
    server.send(&to_a_chat).await?;
    let (subject, html) = server.last_email()?;
    assert!(subject.starts_with("Telegram notifications not enabled for "));
    assert!(html.contains("A Telegram notification was not sent. Telegram is off in this project."));
    assert!(!html.contains("Checkout API") && !html.contains("-1001"));
    assert_eq!(server.mail.sent().len(), 4);
    Ok(())
}

/// A channel that is off is told of once while it stays off, whatever is sent and paid on the
/// others; each channel for itself; and again the next time it is off, once somebody switched it
/// on (#18245). What a project pays for its messages changes none of it.
#[tokio::test]
async fn owners_hear_once_of_each_channel_each_time_it_is_off() -> TestResult {
    let Some(server) = Server::start(true, 500).await? else {
        return Ok(());
    };
    let page = || async {
        server.send(&sms("Checkout API is down")).await?;
        server.send(&call()).await
    };

    server.switch(PaidMessagingChannel::Sms, false).await?;
    for _ in 0..2 {
        assert_eq!(page().await?, ChannelGateOutcome::Allowed);
    }
    let mut expected = vec!["SMS notifications not enabled for Acme"];
    assert_eq!(server.told(), expected);
    // The calls went out, and were paid for.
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
    server.set_balance(0).await?;
    for _ in 0..2 {
        page().await?;
    }
    expected.push("Low SMS and Call Balance for Acme");
    assert_eq!(server.told(), expected);
    Ok(())
}

/// The owners of a project whose balance does not pay for a message are told how much is left
/// beside what it costs, or that nothing is, and where to add to it - by its name alone from a
/// server that has no address to link to.
#[tokio::test]
async fn owners_are_told_what_the_balance_lacks_and_where_to_add_to_it() -> TestResult {
    let Some(server) = Server::start(true, 3).await? else {
        return Ok(());
    };

    server.send(&sms("Checkout API is down")).await?;
    let (subject, html) = server.last_email()?;
    assert_eq!(subject, "Low SMS and Call Balance for Acme");
    let page = server.channels_page();
    let add = "Add balance in Project Settings &gt; Notifications &gt; Notification Channels, or turn on Auto Recharge there so it does not run out.";
    for said in [
        "We tried to send an SMS to +15557654321 with message:",
        "Checkout API is down",
        &format!("This SMS was not sent. This project&#39;s balance (0.03\u{A0}USD) is less than this SMS costs (0.05\u{A0}USD). {add}"),
        &format!(r#"<a href="{page}">{page}</a>"#),
    ] {
        assert!(html.contains(said), "{said} is missing in {html}");
    }

    server.set_balance(0).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "lowCallAndSMSBalanceNotificationSentToOwners" = FALSE
           WHERE "_id" = $1"#,
    )
    .bind(server.project_id)
    .execute(&server.pool)
    .await?;
    let message = message(
        PaidMessagingChannel::WhatsApp,
        3,
        Some("Checkout API is down"),
    );
    let (pool, mail) = (&server.pool, Some(&server.mail_service));
    check_project_channel_gate_with_notice(pool, server.project_id, &message, mail, "").await?;
    let (subject, html) = server.last_email()?;
    assert_eq!(subject, "Low WhatsApp message balance for Acme");
    let said =
        format!("This WhatsApp message was not sent. This project&#39;s balance is used up. {add}");
    assert!(html.contains(&said), "{said} is missing in {html}");
    assert!(!html.contains("settings/notification-settings"), "{html}");
    assert_eq!(server.mail.sent().len(), 2);
    Ok(())
}

/// Where the balance pays for messages, one whose price is not set waits for a balance too
/// (#15935).
#[tokio::test]
async fn a_message_without_a_price_waits_while_the_balance_is_used_up() -> TestResult {
    let Some(server) = Server::start(true, 0).await? else {
        return Ok(());
    };
    for balance in [-5, 0, 1] {
        server.set_balance(balance).await?;
        for channel in PaidMessagingChannel::ALL {
            let expected = if balance > 0 {
                ChannelGateOutcome::Allowed
            } else {
                ChannelGateOutcome::LowBalance {
                    current_cents: balance,
                    required_cents: 0,
                }
            };
            let outcome = server.send(&message(channel, 0, None)).await?;
            assert_eq!(outcome, expected, "{channel:?} on {balance}");
        }
    }
    assert_eq!(server.balance().await?, 1);
    Ok(())
}
