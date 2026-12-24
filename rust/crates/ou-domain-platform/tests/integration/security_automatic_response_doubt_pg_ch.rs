//! `SecurityAutomaticResponse:LiftOnDoubt`: somebody signs in from an address that a policy
//! blocked, and the block is lifted however many newer ones there are (#17630).

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::testing::Outage;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_automatic_response::doubt::lift_on_doubt;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_jobs::PgJobQueue;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::owed_emails::send_queued_emails;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// More than one run read of all projects together, before (#17630).
const MANY: i32 = 2_001;
const OFFICE: &str = "198.51.100.7";

/// The emails sent.
#[derive(Debug, Clone, Default)]
struct Mailbox(Arc<Mutex<Vec<EmailMessage>>>);

#[async_trait]
impl MailTransport for Mailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Mailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<std::time::Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

/// A project with a Security Admin and a policy.
struct World {
    pool: PgPool,
    ch: ClickHouseClient,
    deps: ExecutorDeps,
    mailbox: Mailbox,
    project: Uuid,
    policy: Uuid,
    now: DateTime<Utc>,
}

impl World {
    async fn new(pool: PgPool, ch: ClickHouseClient) -> TestResult<Self> {
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let [project, policy, team, user] = [(); 4].map(|()| Uuid::new_v4());
        for (statement, ids) in [
            (
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', 'acme')"#,
                vec![project],
            ),
            (
                r#"INSERT INTO "SecurityAutomaticResponsePolicy" ("_id", "version", "projectId", "name", "mode")
                   VALUES ($1, 1, $2, 'Block scanners', 'On')"#,
                vec![policy, project],
            ),
            (
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ($1, 1, $2, 'Security', 'security')"#,
                vec![team, project],
            ),
            (
                r#"INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission", "scope", "isBlockPermission")
                   VALUES (1, $1, $2, 'SecurityAdmin', 'All', FALSE)"#,
                vec![project, team],
            ),
            (
                r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
                   VALUES ($1, 1, 'Maya', 'maya@example.com', 'maya', TRUE)"#,
                vec![user],
            ),
            (
                r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES (1, $1, $2, $3, TRUE)"#,
                vec![project, team, user],
            ),
            (
                r#"INSERT INTO "GlobalConfig" ("_id", "version", "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
                   VALUES ($1, 1, 'Custom SMTP', 'smtp.example.com', 587, 'security@example.com', 'OneUptime')
                   ON CONFLICT ("_id") DO UPDATE SET
                       "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
                       "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
                       "smtpFromName" = EXCLUDED."smtpFromName""#,
                vec![Uuid::nil()],
            ),
        ] {
            let mut insert = sqlx::query(statement);
            for id in ids {
                insert = insert.bind(id);
            }
            insert.execute(&pool).await?;
        }

        let mut hooks = PgHookRegistry::new();
        let hook_deps = SecurityDataHookDeps::new(Some(pool.clone()), None);
        register_model_hooks(&mut hooks, &hook_deps)?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: "undo-on-doubt-test-encryption-secret".to_string(),
                hooks,
                ..PgServiceConfig::default()
            },
        ));
        let mailbox = Mailbox::default();
        let mail = MailService::new(
            Arc::new(PgEmailStore::new(Arc::clone(&service))),
            Arc::new(mailbox.clone()),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings::default(),
            "https://oneuptime.example.com/admin".to_string(),
        );
        let cache = Arc::new(LocalCacheBackend::new(64));
        let deps = ExecutorDeps::new(pool.clone(), service, cache)
            .with_clickhouse(ch.clone())
            .with_mail_service(Arc::new(mail));
        Ok(Self {
            pool,
            ch,
            deps,
            mailbox,
            project,
            policy,
            now: Utc::now(),
        })
    }

    /// `count` addresses from `first` on that the policy blocked for `duration`, `hours` ago,
    /// with their blocks in `state`; a trial run's when they have none.
    async fn blocked(
        &self,
        (first, count): (&str, i32),
        duration: &str,
        hours: i64,
        state: Option<&str>,
    ) -> TestResult {
        sqlx::query(
            r#"WITH addresses AS (
                   SELECT gen_random_uuid() AS "id", host($1::inet + n) AS "value"
                   FROM generate_series(0, $2 - 1) n
               ), blocks AS (
                   INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "indicatorType",
                       "value", "state", "source", "securityAutomaticResponsePolicyId", "createdAt")
                   SELECT "id", 1, $3, 'IpAddress', "value", $4, 'AutomaticResponse', $5, $6
                   FROM addresses WHERE $4 IS NOT NULL
               )
               INSERT INTO "SecurityAutomaticResponseAction" ("version", "projectId",
                   "securityAutomaticResponsePolicyId", "policyName", "value", "outcome",
                   "isTrialRun", "duration", "blockedAt", "createdAt", "securityBlockId")
               SELECT 1, $3, $5, 'Block scanners', "value", 'Blocked', $4 IS NULL, $7, $6, $6,
                      CASE WHEN $4 IS NOT NULL THEN "id" END
               FROM addresses"#,
        )
        .bind(first)
        .bind(count)
        .bind(self.project)
        .bind(state)
        .bind(self.policy)
        .bind(self.now - Duration::hours(hours))
        .bind(duration)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Jane signs in to the identity provider from `address`, `hours` ago.
    async fn signs_in(&self, address: &str, hours: i64) -> TestResult {
        let at = self.now - Duration::hours(hours);
        let event = json!({
            "projectId": self.project,
            "time": format_clickhouse_datetime64(at),
            "eventUid": Uuid::new_v4(),
            "classUid": 3002,
            "className": "Authentication",
            "statusName": "Success",
            "principalUser": "jane@example.com",
            "principalIp": address,
            "retentionDate": format_clickhouse_datetime(self.now + Duration::days(30)),
            "createdAt": format_clickhouse_datetime(at),
        });
        self.ch
            .insert_json_each_row_bytes("SecurityEventItemV1", event.to_string().as_bytes())
            .await?;
        Ok(())
    }

    /// Whom an email went to since the last look, with its subject, once the queue sent what waits
    /// in it.
    async fn told(&self) -> TestResult<Vec<(String, String)>> {
        send_queued_emails(&self.pool, &self.deps.effective_mail_service()).await?;
        let sent = std::mem::take(&mut *self.mailbox.0.lock());
        let sent = sent.into_iter().map(|email| (email.to, email.subject));
        Ok(sent.collect())
    }

    /// The addresses whose blocks were lifted, and those of trial runs where somebody was seen.
    async fn doubted(&self) -> TestResult<(Vec<String>, Vec<String>)> {
        let lifted = r#"SELECT "value" FROM "SecurityBlock" WHERE "state" = 'Lifted' ORDER BY 1"#;
        let seen = r#"SELECT "value" FROM "SecurityAutomaticResponseAction"
                      WHERE "isTrialRun" AND "doubtSeenAt" IS NOT NULL ORDER BY 1"#;
        Ok((
            sqlx::query_scalar(lifted).fetch_all(&self.pool).await?,
            sqlx::query_scalar(seen).fetch_all(&self.pool).await?,
        ))
    }
}

/// Thousands of newer blocks, whether they have ended or a trial run would have made them, keep
/// none that is in force from being asked about.
#[tokio::test]
async fn a_block_in_force_is_lifted_however_many_newer_ones_there_are() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["SecurityEventItemV1", "SpanItemV3", "LogItemV3"];
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let world = World::new(pool, ch).await?;
    world
        .blocked((OFFICE, 1), "SevenDays", 48, Some("Active"))
        .await?;
    world
        .blocked(("203.0.113.9", 1), "SevenDays", 47, Some("Active"))
        .await?;
    world
        .blocked(("10.1.0.0", MANY), "OneHour", 3, Some("Expired"))
        .await?;
    world
        .blocked(("10.2.0.0", MANY), "SevenDays", 2, None)
        .await?;
    world
        .blocked(("10.3.0.0", 1), "SevenDays", 40, None)
        .await?;
    // From the office, from an address of the trial run that has all the others before it, and
    // from one whose block is over.
    for (address, hours) in [(OFFICE, 1), ("10.3.0.0", 1), ("10.1.0.0", 1)] {
        world.signs_in(address, hours).await?;
    }
    // And from the other blocked address, but before it was blocked.
    world.signs_in("203.0.113.9", 50).await?;

    assert_eq!(lift_on_doubt(&world.deps, world.now).await?, 2);
    let (lifted, seen) = world.doubted().await?;
    assert_eq!(lifted, [OFFICE]);
    assert_eq!(seen, ["10.3.0.0"]);
    let subject = format!("Block scanners policy lifted its block of {OFFICE}");
    let maya = [("maya@example.com".to_string(), subject)];
    assert_eq!(world.told().await?, maya);

    // Once.
    assert_eq!(lift_on_doubt(&world.deps, world.now).await?, 0);
    assert!(world.told().await?.is_empty());
    Ok(())
}

/// While the queue takes no email the block stays as it is, and is not marked as seen to: the next
/// pass lifts it and tells who turns policies on, once.
#[tokio::test]
async fn a_block_is_seen_to_once_it_is_lifted_and_its_email_is_on_its_way() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["SecurityEventItemV1", "SpanItemV3", "LogItemV3"];
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let world = World::new(pool, ch).await?;
    world
        .blocked((OFFICE, 1), "SevenDays", 48, Some("Active"))
        .await?;
    world.signs_in(OFFICE, 1).await?;
    let seen_at = r#"SELECT "doubtSeenAt" FROM "SecurityAutomaticResponseAction""#;

    let outage = Outage::of_writes(&world.pool, &["ou_jobs"]).await?;
    assert_eq!(lift_on_doubt(&world.deps, world.now).await?, 0);
    outage.end(&world.pool).await?;
    assert!(world.doubted().await?.0.is_empty());
    let seen: Option<DateTime<Utc>> = sqlx::query_scalar(seen_at).fetch_one(&world.pool).await?;
    assert_eq!(seen, None);
    assert!(world.told().await?.is_empty());

    assert_eq!(lift_on_doubt(&world.deps, world.now).await?, 1);
    assert_eq!(world.doubted().await?.0, [OFFICE]);
    let seen: Option<DateTime<Utc>> = sqlx::query_scalar(seen_at).fetch_one(&world.pool).await?;
    assert!(seen.is_some());
    let subject = format!("Block scanners policy lifted its block of {OFFICE}");
    let maya = [("maya@example.com".to_string(), subject)];
    assert_eq!(world.told().await?, maya);
    Ok(())
}
