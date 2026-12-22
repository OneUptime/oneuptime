//! Whether each firewall still reads its blocklist feed, on a test PostgreSQL, as the server
//! runs `SecurityBlocklist:CheckFeedsAreRead` (#14511): the feed's usual interval kept from its
//! fetches, and the project's owners emailed once each time a firewall stops reading it. Each
//! test looks at the emails the owners got and the columns written.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_blocklist_feed_health::check_feeds;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const JOB: &str = "SecurityBlocklist:CheckFeedsAreRead";

#[derive(Debug, Default)]
struct Mailbox(Mutex<Vec<EmailMessage>>);

impl Mailbox {
    fn take(&self) -> Vec<EmailMessage> {
        std::mem::take(&mut *self.0.lock())
    }
}

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0 .0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for ToMailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(ToMailbox(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(ToMailbox(Arc::clone(&self.0)))
    }
}

struct World {
    pool: PgPool,
    service: Arc<PgService>,
    mailbox: Arc<Mailbox>,
    mail: Arc<MailService>,
    deps: ExecutorDeps,
    project: Uuid,
}

async fn member(pool: &PgPool, project: Uuid, permission: &str, name: &str) -> TestResult<Uuid> {
    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("{name}'s team"))
    .bind(format!("team-{}", team.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'All', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(permission)
    .execute(pool)
    .await?;
    let user = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(user)
    .bind(name)
    .bind(format!("{}@acme.example.com", name.to_lowercase()))
    .bind(format!("usr-{}", user.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(user)
}

/// The server's own mail settings, as an install that sends email has them.
async fn mail_server(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
               "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
           VALUES ($1, NOW(), NOW(), 1, 'Custom SMTP', 'smtp.example.com', 587,
                   'security@example.com', 'OneUptime')
           ON CONFLICT ("_id") DO UPDATE SET
               "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
               "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName""#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    Ok(())
}

async fn world(pool: &PgPool) -> TestResult<World> {
    mail_server(pool).await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(pool)
    .await?;
    member(pool, project, "ProjectOwner", "Olga").await?;
    member(pool, project, "SecurityAdmin", "Max").await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mailbox = Arc::new(Mailbox::default());
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(ToMailbox(Arc::clone(&mailbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.com/admin".to_string(),
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ]))
    .with_mail_service(Arc::clone(&mail));
    Ok(World {
        pool: pool.clone(),
        service,
        mailbox,
        mail,
        deps,
        project,
    })
}

impl World {
    /// A feed a firewall fetched at each of `fetched`, the latest its last fetch.
    async fn feed(
        &self,
        name: &str,
        firewall: &str,
        has_secret: bool,
        fetched: &[DateTime<Utc>],
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityBlocklistFeed" ("_id", "version", "projectId", "name", "firewall", "secretHint",
                   "lastFetchedAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .bind(firewall)
        .bind(has_secret.then_some("ab12"))
        .bind(fetched.iter().max())
        .execute(&self.pool)
        .await?;
        for at in fetched {
            self.fetched(id, *at).await?;
        }
        Ok(id)
    }

    async fn fetched(&self, feed: Uuid, at: DateTime<Utc>) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "SecurityBlocklistFeedFetch" ("_id", "version", "projectId", "securityBlocklistFeedId", "fetchedAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(feed)
        .bind(at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The feed's usual interval, in seconds, and when its owners were told it stopped.
    async fn state(&self, feed: Uuid) -> TestResult<(Option<i32>, Option<DateTime<Utc>>)> {
        Ok(sqlx::query_as(
            r#"SELECT "usualFetchIntervalInSeconds", "stoppedReadingToldAt" FROM "SecurityBlocklistFeed" WHERE "_id" = $1"#,
        )
        .bind(feed)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn run(&self) -> TestResult<u64> {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_workers::register_executors(&mut registry, &self.deps);
        ou_domain_platform::register_executors(&mut registry, &self.deps);
        let spec = find_job_spec(JOB, false).ok_or("the job is in the catalog")?;
        assert!(registry.runs(spec), "{JOB} runs on the server");
        let ctx = WorkerJobContext::new(JOB, spec.queue, json!({}), JobDeadline::none());
        Ok(registry
            .resolve(spec)
            .execute(spec, &ctx)
            .await?
            .records_processed)
    }
}

/// Every five minutes up to `last`, `polls` polls of the list and its MD5.
fn every_five_minutes(last: DateTime<Utc>, polls: i64) -> Vec<DateTime<Utc>> {
    (0..polls)
        .flat_map(|poll| {
            let at = last - ChronoDuration::minutes(5 * poll);
            [at, at - ChronoDuration::seconds(1)]
        })
        .collect()
}

#[tokio::test]
async fn the_owners_are_told_once_each_time_a_firewall_stops_reading_its_feed() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let now = Utc::now();
    // It fetched every five minutes, and stopped 45 minutes ago.
    let stopped = w
        .feed(
            "Edge PAN",
            "PaloAlto",
            true,
            &every_five_minutes(now - ChronoDuration::minutes(45), 6),
        )
        .await?;
    // Still read, two minutes ago.
    let reading = w
        .feed(
            "Office FortiGate",
            "FortiGate",
            true,
            &every_five_minutes(now - ChronoDuration::minutes(2), 6),
        )
        .await?;
    // Its secret was revoked: stopped on purpose.
    let revoked = w
        .feed(
            "Old pfSense",
            "PfSense",
            false,
            &every_five_minutes(now - ChronoDuration::days(5), 3),
        )
        .await?;
    // Never fetched: not set up yet.
    let unread = w.feed("New one", "Other", true, &[]).await?;

    assert_eq!(
        w.run().await?,
        3,
        "every feed a firewall fetched is looked at"
    );
    let mail = w.mailbox.take();
    assert_eq!(
        mail.iter().map(|m| m.to.as_str()).collect::<Vec<_>>(),
        vec!["olga@acme.example.com"],
        "only the project's owners are told"
    );
    assert_eq!(
        mail[0].subject,
        "Your firewall stopped reading the blocklist feed Edge PAN"
    );
    let html = mail[0].html.replace("&nbsp;", "\u{a0}");
    assert!(html.contains("Your firewall stopped reading the blocklist feed Edge PAN 45\u{a0}minutes ago, though it usually reads it every 5\u{a0}minutes."), "{html}");
    assert!(html.contains(&format!(
        "https://oneuptime.example.com/dashboard/{}/security-events/blocklist/feeds/{stopped}",
        w.project
    )));
    let (usual, told) = w.state(stopped).await?;
    assert_eq!(usual, Some(300));
    assert!(told.is_some());
    assert_eq!(w.state(reading).await?, (Some(300), None));
    assert_eq!(w.state(revoked).await?, (Some(300), None));
    assert_eq!(w.state(unread).await?, (None, None));

    // Told once: the next pass finds it told.
    w.run().await?;
    assert!(w.mailbox.take().is_empty());

    // The firewall reads it again - its next fetch clears the mark - and stops again: told again.
    let again = now + ChronoDuration::minutes(1);
    w.fetched(stopped, again).await?;
    sqlx::query(
        r#"UPDATE "SecurityBlocklistFeed" SET "lastFetchedAt" = $2, "stoppedReadingToldAt" = NULL WHERE "_id" = $1"#,
    )
    .bind(stopped)
    .bind(again)
    .execute(&pool)
    .await?;
    let later = again + ChronoDuration::minutes(20);
    // The other firewall kept reading its feed all along.
    w.fetched(reading, later - ChronoDuration::minutes(1))
        .await?;
    sqlx::query(r#"UPDATE "SecurityBlocklistFeed" SET "lastFetchedAt" = $2 WHERE "_id" = $1"#)
        .bind(reading)
        .bind(later - ChronoDuration::minutes(1))
        .execute(&pool)
        .await?;
    let summary = check_feeds(
        &pool,
        &w.service,
        &w.mail,
        &DashboardUrl::from_env(&w.deps.env),
        later,
    )
    .await?;
    assert_eq!(summary.told, 1);
    let mail = w.mailbox.take();
    assert_eq!(mail.len(), 1);
    assert!(mail[0]
        .html
        .replace("&nbsp;", "\u{a0}")
        .contains("20\u{a0}minutes ago"));
    Ok(())
}
