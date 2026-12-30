//! Whether each firewall still reads its blocklist feed, on a test PostgreSQL, as the server
//! runs `SecurityBlocklist:CheckFeedsAreRead` (#14511): the feed's usual interval kept from its
//! fetches, and the project's owners emailed once each time a firewall stops reading it. Each
//! test looks at the emails the owners got and the columns written.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::test_mail::TestMail;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::testing::run_owed_notices;
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const JOB: &str = "SecurityBlocklist:CheckFeedsAreRead";

struct World {
    pool: PgPool,
    mail: TestMail,
    /// The server's jobs, each with what carries it out.
    jobs: DomainExecutorRegistry,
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

async fn world(pool: &PgPool) -> TestResult<World> {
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
    let mail = TestMail::default();
    let mail_service = mail.service(Arc::clone(&service));
    let deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ]))
    .with_mail_service(mail_service);
    let mut jobs = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut jobs, &deps);
    ou_domain_platform::register_executors(&mut jobs, &deps);
    Ok(World {
        pool: pool.clone(),
        mail,
        jobs,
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

    /// Runs the job that looks at each feed: how many it looked at.
    async fn run(&self) -> TestResult<u64> {
        let spec = find_job_spec(JOB, false).ok_or("the job is in the catalog")?;
        assert!(self.jobs.runs(spec), "{JOB} runs on the server");
        let ctx = WorkerJobContext::new(JOB, spec.queue, json!({}), JobDeadline::none());
        let done = self.jobs.resolve(spec).execute(spec, &ctx).await?;
        Ok(done.records_processed)
    }

    /// Has the owners told what they are owed: what failed.
    async fn tell(&self) -> TestResult<Vec<String>> {
        Ok(run_owed_notices(&self.jobs, &self.pool).await?)
    }

    /// The firewall fetches `feed` at `at`: whoever was told that it stopped is not any more.
    async fn reads_again(&self, feed: Uuid, at: DateTime<Utc>) -> TestResult {
        self.fetched(feed, at).await?;
        sqlx::query(
            r#"UPDATE "SecurityBlocklistFeed" SET "lastFetchedAt" = $2, "stoppedReadingToldAt" = NULL WHERE "_id" = $1"#,
        )
        .bind(feed)
        .bind(at)
        .execute(&self.pool)
        .await?;
        Ok(())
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
    // Only the project's owners are told, once the mail server takes it.
    w.mail.refuse(1);
    assert_eq!(w.tell().await?.len(), 1);
    assert!(w.tell().await?.is_empty());
    let subject = "Your firewall stopped reading the blocklist feed Edge PAN";
    let told = ("olga@acme.example.com".to_string(), subject.to_string());
    assert_eq!(w.mail.taken(), std::slice::from_ref(&told));
    let html = w.mail.bodies().concat().replace("&nbsp;", "\u{a0}");
    assert!(html.contains("Your firewall stopped reading the blocklist feed Edge PAN 45\u{a0}minutes ago, though it usually reads it every 5\u{a0}minutes."), "{html}");
    assert!(html.contains(&format!(
        "https://oneuptime.example.com/dashboard/{}/security-events/blocklist/feeds/{stopped}",
        w.project
    )));
    let (usual, told_at) = w.state(stopped).await?;
    assert_eq!(usual, Some(300));
    assert!(told_at.is_some());
    assert_eq!(w.state(reading).await?, (Some(300), None));
    assert_eq!(w.state(revoked).await?, (Some(300), None));
    assert_eq!(w.state(unread).await?, (None, None));

    // Told once: the next pass finds it told.
    w.run().await?;
    assert!(w.tell().await?.is_empty());
    assert_eq!(w.mail.taken().len(), 1);

    // The firewall reads it again and stops again: told again.
    w.reads_again(stopped, now - ChronoDuration::minutes(20))
        .await?;
    w.run().await?;
    assert!(w.tell().await?.is_empty());
    assert_eq!(w.mail.taken(), [told.clone(), told]);
    let html = w.mail.bodies().concat().replace("&nbsp;", "\u{a0}");
    assert!(html.contains("20\u{a0}minutes ago"), "{html}");
    Ok(())
}

#[tokio::test]
async fn owners_who_could_not_be_told_of_a_feed_are_not_told_once_it_is_read_again() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let now = Utc::now();
    let fetched = every_five_minutes(now - ChronoDuration::minutes(45), 6);
    let feed = w.feed("Edge PAN", "PaloAlto", true, &fetched).await?;
    w.run().await?;
    w.mail.refuse(1);
    assert_eq!(w.tell().await?.len(), 1);

    w.reads_again(feed, now).await?;
    assert!(w.tell().await?.is_empty());
    assert!(w.mail.taken().is_empty());
    Ok(())
}
