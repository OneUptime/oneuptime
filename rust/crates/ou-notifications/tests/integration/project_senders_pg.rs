//! A project's own phone account and mail server, as messages go out through them (#18118): one
//! recipient who is refused says nothing of them, what stops them is written down, and with it
//! that the project's owners are owed the news, once each time. Every message is a test that an
//! owner sends, through stand-ins of Twilio and of the project's mail server. How the owners are
//! told is tested with the workers' job.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::Router;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use ou_db_pg::testing::owed_notices;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailTransports};
use ou_notifications::email_settings::{EmailServer, SendGridConfig};
use ou_notifications::project_notices::{FailingSenderNotice, FAILING_SENDER_NOTICE_JOB_NAME};
use ou_notifications::project_sending::{
    record_project_sending_outcome, FailingSender, ProjectFailure, ProjectMessage,
    ProjectSendingOutcome, Stopped,
};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::voice_sms::TelephonyError;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::router_support::{
    mail_service_through, post_json_with_headers, router, BoxError, FakeProvider, PostOffice,
    TestAuthFixture, TestResult,
};
use crate::telephony_support::PUBLIC_URL;

/// What a provider says of the next message.
#[derive(Debug, Clone, Copy)]
enum Says {
    Taken,
    /// Its recipient gets none.
    NotThem,
    /// It has too much to do.
    NotNow,
    /// The project is not let in.
    NotYou,
}

fn twilio(says: Says) -> (StatusCode, String) {
    let refusal = |code, message| json!({ "code": code, "message": message });
    let (status, answer) = match says {
        Says::Taken => (
            StatusCode::CREATED,
            json!({ "sid": "message-1", "status": "queued" }),
        ),
        Says::NotThem => (
            StatusCode::BAD_REQUEST,
            refusal(21211, "The 'To' number is not a valid phone number."),
        ),
        Says::NotNow => (
            StatusCode::BAD_REQUEST,
            refusal(14107, "SMS send rate limit exceeded"),
        ),
        Says::NotYou => (StatusCode::UNAUTHORIZED, refusal(20003, "Authenticate")),
    };
    (status, answer.to_string())
}

/// The mail server of the project, which says this.
#[derive(Debug)]
struct ProjectsMailServer(Says);

#[async_trait]
impl MailTransport for ProjectsMailServer {
    fn provider_name(&self) -> &'static str {
        "ProjectsMailServer"
    }

    async fn send_mail(&self, _email: &EmailMessage) -> Result<Option<String>, EmailError> {
        const TO: &str = "Can't send mail - all recipients were rejected";
        let (step, code, answer) = match self.0 {
            Says::Taken => return Ok(None),
            Says::NotThem => (TO, 550, "550 5.1.1 No such user"),
            Says::NotNow => (TO, 451, "451 4.3.2 Too many connections, try again later"),
            Says::NotYou => (
                "Invalid login",
                535,
                "535 5.7.8 Authentication credentials invalid",
            ),
        };
        Err(EmailError::Smtp {
            response_code: Some(code),
            response: answer.to_owned(),
            message: format!("{step}: {answer}"),
            refused_inline_images: false,
        })
    }
}

/// That mail server, and the one OneUptime itself sends through.
#[derive(Debug)]
struct MailServers {
    says: Arc<Mutex<Says>>,
    own: PostOffice,
}

#[async_trait]
impl MailTransports for MailServers {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(ProjectsMailServer(*self.says.lock())))
    }

    fn server_sendgrid(&self, config: &SendGridConfig) -> Box<dyn MailTransport> {
        self.own.server_sendgrid(config)
    }
}

/// One of the project's senders, and how a test goes out through it.
#[derive(Debug, Clone)]
struct Sender {
    table: &'static str,
    id: Uuid,
    /// Where a test is asked for, and what with.
    asks: &'static str,
    asked: Value,
    /// What its owners read first, and where they put it right.
    subject: &'static str,
    settings: &'static str,
}

impl Sender {
    fn failing(&self, kept: &Kept) -> Option<FailingSender> {
        if self.table == "ProjectSMTPConfig" {
            FailingSender::of_mail_server(Some(&kept.health))
        } else {
            FailingSender::of_account(Some(&kept.health), Some("Calls and SMS"))
        }
    }
}

/// What is kept of a sender.
#[derive(Debug, Clone, PartialEq)]
struct Kept {
    health: Value,
    is_told: bool,
    /// Which version of its row that is.
    version: String,
}

/// A project with two owners, a phone account and a mail server.
struct World {
    _database: TestPgDatabase,
    pool: PgPool,
    app: Router,
    auth: TestAuthFixture,
    says: Arc<Mutex<Says>>,
    project: Uuid,
    account: Uuid,
    mail_server: Uuid,
}

impl World {
    async fn start() -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let says = Arc::new(Mutex::new(Says::Taken));
        let mail_servers = MailServers {
            says: Arc::clone(&says),
            own: PostOffice::default(),
        };
        let provider = {
            let says = Arc::clone(&says);
            FakeProvider::answering(move |_| twilio(*says.lock())).await?
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mail = mail_service_through(Arc::new(mail_servers), &service, PUBLIC_URL);
        let auth = TestAuthFixture::build()?;
        let state = NotificationRouterState {
            mail_service: Some(mail),
            twilio_api_base_url_override: Some(provider.base_url.clone()),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(auth.resolver.clone())
        .with_pg_stores(pool.clone(), service, None);
        let mut world = Self {
            _database: database,
            pool,
            app: router(state),
            project: Uuid::parse_str(&auth.project_id)?,
            auth,
            says,
            account: Uuid::nil(),
            mail_server: Uuid::nil(),
        };
        world.fill().await?;
        Ok(Some(world))
    }

    async fn fill(&mut self) -> TestResult {
        let project = self.project;
        let row = json!({
            "_id": project, "name": "Acme", "slug": "acme",
            "enableSmsNotifications": true, "enableCallNotifications": true,
        });
        self.write("Project", row).await?;
        for (name, permission) in [
            ("ada", "ProjectOwner"),
            ("ben", "ProjectOwner"),
            ("cleo", "ProjectAdmin"),
        ] {
            let email = format!("{name}@example.com");
            let person = json!({ "name": name, "slug": name, "email": email });
            let person = self.write("User", person).await?;
            let team = json!({ "projectId": project, "name": name, "slug": name });
            let team = self.write("Team", team).await?;
            let member = json!({
                "projectId": project, "teamId": team, "userId": person,
                "hasAcceptedInvitation": true,
            });
            self.write("TeamMember", member).await?;
            let may = json!({
                "projectId": project, "teamId": team, "permission": permission,
                "isBlockPermission": false, "scope": "All",
            });
            self.write("TeamPermission", may).await?;
        }
        let account = json!({
            "projectId": project, "name": "On-call <account>", "slug": "on-call",
            "usedFor": "Calls and SMS", "twilioAccountSID": "AC1", "twilioAuthToken": "token",
            "twilioPrimaryPhoneNumber": "+14155550100",
        });
        self.account = self.write("ProjectCallSMSConfig", account).await?;
        let mail_server = json!({
            "projectId": project, "name": "Page mail", "slug": "page-mail",
            "hostname": "mail.example.com", "port": 587, "secure": false,
            "username": "acme", "password": "made-up-for-a-test",
            "fromEmail": "status@example.com", "fromName": "Acme",
        });
        self.mail_server = self.write("ProjectSMTPConfig", mail_server).await?;
        Ok(())
    }

    /// Writes a row, with an id of its own unless it names one, and gives the id.
    async fn write(&self, table: &str, columns: Value) -> Result<Uuid, BoxError> {
        let mut row = json!({ "_id": Uuid::new_v4(), "version": 1 });
        for (column, value) in columns.as_object().into_iter().flatten() {
            row[column] = value.clone();
        }
        let names = row.as_object().into_iter().flatten();
        let names: Vec<String> = names.map(|(column, _)| format!(r#""{column}""#)).collect();
        let names = names.join(", ");
        let insert = format!(
            r#"INSERT INTO "{table}" ({names})
               SELECT {names} FROM jsonb_populate_record(NULL::"{table}", $1) RETURNING "_id""#
        );
        let id = sqlx::query_scalar(AssertSqlSafe(insert)).bind(row);
        Ok(id.fetch_one(&self.pool).await?)
    }

    fn sms(&self) -> Sender {
        Sender {
            table: "ProjectCallSMSConfig",
            id: self.account,
            asks: "/api/notification/sms/test",
            asked: json!({ "callSMSConfigId": self.account, "toPhone": "+14155550101" }),
            subject: "Twilio config On-call <account> isn't sending for Acme",
            settings: "notification-settings#twilio-config",
        }
    }

    fn call(&self) -> Sender {
        Sender {
            asks: "/api/notification/call/test",
            ..self.sms()
        }
    }

    fn email(&self) -> Sender {
        Sender {
            table: "ProjectSMTPConfig",
            id: self.mail_server,
            asks: "/api/notification/smtp-config/test",
            asked: json!({ "smtpConfigId": self.mail_server, "toEmail": "dora@example.com" }),
            subject: "SMTP config Page mail isn't sending for Acme",
            settings: "notification-settings#custom-smtp-configs",
        }
    }

    async fn kept(&self, sender: &Sender) -> Result<Kept, sqlx::Error> {
        let kept = format!(
            r#"SELECT COALESCE("sendingHealth", '{{}}'),
                      COALESCE("failingNoticeSentToOwners", FALSE), "xmin"::text
               FROM "{}" WHERE "_id" = $1"#,
            sender.table
        );
        let kept = sqlx::query_as(AssertSqlSafe(kept)).bind(sender.id);
        let (health, is_told, version) = kept.fetch_one(&self.pool).await?;
        Ok(Kept {
            health,
            is_told,
            version,
        })
    }

    /// What is kept of the sender after a test that its provider says this of.
    async fn test(&self, sender: &Sender, says: Says) -> Result<Kept, BoxError> {
        *self.says.lock() = says;
        let headers = self.auth.owner_headers();
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let reply = post_json_with_headers(&self.app, sender.asks, &headers, &sender.asked).await?;
        let is_sent = reply.status == StatusCode::OK;
        let is_taken = matches!(says, Says::Taken);
        assert_eq!(is_sent, is_taken, "{}: {}", reply.status, reply.text());
        Ok(self.kept(sender).await?)
    }

    /// Lets so many minutes pass since what is kept of the sender.
    async fn pass(&self, sender: &Sender, minutes: i64) -> TestResult {
        let mut health = self.kept(sender).await?.health;
        let parts = health.as_object_mut().into_iter().flatten();
        for (_, kept) in parts.flat_map(|(_, part)| part.as_object_mut().into_iter().flatten()) {
            let moment = kept.as_str().and_then(|text| text.parse().ok());
            if let Some(moment) = moment {
                let earlier: DateTime<Utc> = moment;
                let earlier = earlier - TimeDelta::minutes(minutes);
                *kept = json!(earlier.to_rfc3339_opts(SecondsFormat::Millis, true));
            }
        }
        let table = sender.table;
        let update = format!(r#"UPDATE "{table}" SET "sendingHealth" = $2 WHERE "_id" = $1"#);
        let update = sqlx::query(AssertSqlSafe(update)).bind(sender.id);
        update.bind(health).execute(&self.pool).await?;
        Ok(())
    }

    /// What the project's owners are owed.
    async fn owed(&self) -> Result<Vec<FailingSenderNotice>, BoxError> {
        let owed = owed_notices(&self.pool, FAILING_SENDER_NOTICE_JOB_NAME).await?;
        let owed = owed.into_iter().map(serde_json::from_value);
        Ok(owed.collect::<Result<_, _>>()?)
    }

    /// The job that tells them has ended.
    async fn end_the_job(&self) -> TestResult {
        let done = r#"DELETE FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1"#;
        let done = sqlx::query(done).bind(FAILING_SENDER_NOTICE_JOB_NAME);
        done.execute(&self.pool).await?;
        Ok(())
    }

    /// The project's owners are owed one email, about the sender and with these words in it.
    /// Then they have it.
    async fn owners_are_told(&self, sender: &Sender, words: &[&str]) -> TestResult {
        let owed = self.owed().await?;
        assert_eq!(owed.len(), 1, "{owed:?}");
        let notice = owed[0];
        let dashboard = format!("{PUBLIC_URL}/dashboard");
        let email = notice.email(&self.pool, Some(&dashboard)).await?;
        let email = email.ok_or("there is nothing to tell")?;
        assert_eq!(email.project_id, self.project);
        assert_eq!(email.subject, sender.subject);
        let link = format!("{dashboard}/{}/settings/{}", self.project, sender.settings);
        for words in words.iter().copied().chain([link.as_str()]) {
            assert!(email.html.contains(words), "{words}: {}", email.html);
        }
        notice.note_told(&self.pool).await?;
        self.end_the_job().await?;
        assert!(self.kept(sender).await?.is_told);
        Ok(())
    }
}

/// What a sender says and does not say of itself, message by message.
async fn check(
    of: impl Fn(&World) -> Sender,
    stopped: (Stopped, Stopped),
    refusal: &str,
    busy: &str,
) -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    let sender = of(&world);
    let working = world.test(&sender, Says::Taken).await?;
    assert_eq!((sender.failing(&working), working.is_told), (None, false));
    // One more that goes out is no news, nor is a recipient who is refused.
    for says in [Says::Taken, Says::NotThem, Says::NotThem] {
        assert_eq!(world.test(&sender, says).await?, working, "{says:?}");
    }

    // A provider that has too much to do stops it once that has lasted for a quarter of an hour.
    for minutes in [0, 14] {
        world.pass(&sender, minutes).await?;
        let kept = world.test(&sender, Says::NotNow).await?;
        let failing = sender.failing(&kept);
        assert_eq!((failing, kept.is_told), (None, false), "{minutes}");
    }
    world.pass(&sender, 1).await?;
    let kept = world.test(&sender, Says::NotNow).await?;
    let failing = sender.failing(&kept).ok_or("it does not fail")?;
    assert_eq!(failing.stopped, stopped.0);
    let since = Utc::now() - failing.since;
    assert!(since >= TimeDelta::minutes(15), "{since}");
    assert!(!kept.is_told, "nobody has it yet");
    world
        .owners_are_told(&sender, &[busy, "failed since"])
        .await?;

    // The next message that goes out clears it.
    let kept = world.test(&sender, Says::Taken).await?;
    assert_eq!((sender.failing(&kept), kept.is_told), (None, false));

    // Credentials that are refused stop it at once. Its owners are told anew, and once.
    let refused = world.test(&sender, Says::NotYou).await?;
    let failing = sender.failing(&refused).ok_or("it does not fail")?;
    assert_eq!(failing.stopped, stopped.1);
    world.owners_are_told(&sender, &[refusal]).await?;
    // The same news is written once an hour.
    world.pass(&sender, 59).await?;
    let kept = world.kept(&sender).await?;
    assert_eq!(world.test(&sender, Says::NotYou).await?, kept);
    world.pass(&sender, 1).await?;
    let later = world.test(&sender, Says::NotYou).await?;
    let still = sender.failing(&later).ok_or("it does not fail")?;
    assert_eq!(failing.since - still.since, TimeDelta::hours(1));
    assert_ne!(later.version, kept.version);
    assert!(later.is_told);

    let kept = world.test(&sender, Says::Taken).await?;
    assert_eq!((sender.failing(&kept), kept.is_told), (None, false));
    let more = world.owed().await?;
    assert!(more.is_empty(), "{more:?}");
    Ok(())
}

#[tokio::test]
async fn an_account_fails_for_what_stops_every_sms() -> TestResult {
    check(
        World::sms,
        (Stopped::Sms, Stopped::SmsAndCalls),
        "Twilio said: Authenticate (Twilio error 20003)",
        "Twilio said: SMS send rate limit exceeded (Twilio error 14107)",
    )
    .await
}

#[tokio::test]
async fn an_account_fails_for_what_stops_every_call() -> TestResult {
    check(
        World::call,
        (Stopped::Calls, Stopped::SmsAndCalls),
        "Twilio said: Authenticate (Twilio error 20003)",
        "Twilio said: SMS send rate limit exceeded (Twilio error 14107)",
    )
    .await
}

#[tokio::test]
async fn a_mail_server_fails_for_what_stops_every_email() -> TestResult {
    check(
        World::email,
        (Stopped::Email, Stopped::Email),
        "535 5.7.8 Authentication credentials invalid",
        "451 4.3.2 Too many connections, try again later",
    )
    .await
}

/// As long as nobody was told, the owners are owed the news, with every later news of it too. They
/// are owed nothing any more once the account sends again.
#[tokio::test]
async fn owners_whom_nobody_told_are_owed_it_with_the_next_news() -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    let sender = world.sms();
    world.test(&sender, Says::NotYou).await?;
    // The job tries for days, and then no more.
    assert_eq!(world.owed().await?.len(), 1);
    world.pass(&sender, 60).await?;
    world.test(&sender, Says::NotYou).await?;
    assert_eq!(world.owed().await?.len(), 1);
    world.end_the_job().await?;

    world.pass(&sender, 60).await?;
    assert!(!world.test(&sender, Says::NotYou).await?.is_told);
    let owed = world.owed().await?;
    assert_eq!(owed.len(), 1, "{owed:?}");
    let notice = owed[0];
    assert!(notice.email(&world.pool, None).await?.is_some());

    let kept = world.test(&sender, Says::Taken).await?;
    assert!(notice.email(&world.pool, None).await?.is_none());
    // Whoever was told in that moment is told anew when it fails the next time.
    notice.note_told(&world.pool).await?;
    assert_eq!(world.kept(&sender).await?, kept);
    Ok(())
}

/// Several servers can see the same at the same moment, and the owners are owed it once. What
/// names another project's account writes nothing.
#[tokio::test]
async fn the_owners_are_owed_once_what_several_servers_see_at_once() -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    let sender = world.sms();
    let refused = |project_id| ProjectSendingOutcome {
        project_id,
        sender_id: world.account,
        message: ProjectMessage::Sms,
        failed: Some(ProjectFailure::of_telephony(&TelephonyError::Provider {
            provider: "Twilio".to_owned(),
            status_code: 401,
            message: json!({ "code": 20003, "message": "Authenticate" }).to_string(),
        })),
        at: Utc::now(),
    };
    let before = world.kept(&sender).await?;
    let of_another = refused(Uuid::new_v4());
    record_project_sending_outcome(&world.pool, &of_another).await?;
    assert_eq!(world.kept(&sender).await?, before);

    let mut servers = tokio::task::JoinSet::new();
    for _ in 0..6 {
        let pool = world.pool.clone();
        let outcome = refused(world.project);
        servers.spawn(async move { record_project_sending_outcome(&pool, &outcome).await });
    }
    while let Some(server) = servers.join_next().await {
        server??;
    }
    let kept = world.kept(&sender).await?;
    assert!(sender.failing(&kept).is_some());
    world
        .owners_are_told(&sender, &["Twilio error 20003"])
        .await
}
