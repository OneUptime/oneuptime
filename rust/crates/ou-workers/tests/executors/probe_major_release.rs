//! `Probe:NotifyMajorReleaseBehind` run as the worker runs it on a database with the schema a
//! new installation has: a custom probe a major release behind has its owners told once, for
//! each major release of OneUptime (#9977).

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::probe_major_release::{
    notify_probes_major_release_behind, EVENT_PROBE_MAJOR_RELEASE_BEHIND,
    PROBE_MAJOR_RELEASE_DELIVERY_KIND, PROBE_MAJOR_RELEASE_JOB_NAME,
};
use ou_workers::{notices_on_their_way, ExecutorDeps};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

use super::fixtures::{deps, run_job, TestResult};

/// A mail server that takes every email it is handed.
#[derive(Debug)]
struct Mailbox;

#[async_trait]
impl MailTransport for Mailbox {
    fn provider_name(&self) -> &'static str {
        "ProbeMajorReleaseTestMailbox"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Mailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Mailbox))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Mailbox)
    }
}

/// A server that runs `version`, at app.example.com, whose email goes out.
async fn server(pool: &PgPool, version: &str) -> Result<ExecutorDeps, sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local',
               "smtpPort" = 587, "smtpFromEmail" = 'alerts@oneuptime.com',
               "smtpFromName" = 'OneUptime'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(service)),
        Arc::new(Mailbox),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://app.example.com/admin".to_owned(),
    ));
    Ok(deps(pool, Vec::new())
        .0
        .with_env(EnvSource::from_pairs([
            ("HTTP_PROTOCOL", "https"),
            ("HOST", "app.example.com"),
            ("APP_VERSION", version),
        ]))
        .with_mail_service(mail))
}

struct Project {
    id: Uuid,
    members: Uuid,
}

/// A project with a team its owners are in (ana@) and a team of members.
async fn project(pool: &PgPool) -> Result<Project, sqlx::Error> {
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Acme', $1) RETURNING _id"#,
    )
    .bind(format!("acme-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let members = team(pool, id, "Members").await?;
    let owners = team(pool, id, "Owners").await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, "isBlockPermission")
           VALUES (1, $1, $2, 'ProjectOwner', FALSE)"#,
    )
    .bind(id)
    .bind(owners)
    .execute(pool)
    .await?;
    person(pool, id, owners, "ana@example.com").await?;
    Ok(Project { id, members })
}

pub(super) async fn team(pool: &PgPool, project: Uuid, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug) VALUES (1, $1, $2, $2) RETURNING _id"#,
    )
    .bind(project)
    .bind(name)
    .fetch_one(pool)
    .await
}

/// A member of `team` whose verified address is `email`.
pub(super) async fn person(
    pool: &PgPool,
    project: Uuid,
    team: Uuid,
    email: &str,
) -> Result<Uuid, sqlx::Error> {
    let user: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, slug) VALUES (1, $1, $2) RETURNING _id"#,
    )
    .bind(email)
    .bind(format!("user-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" (version, "projectId", "userId", email, "isVerified", "verificationCode")
           VALUES (1, $1, $2, $3, TRUE, '000000')"#,
    )
    .bind(project)
    .bind(user)
    .bind(email)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, TRUE)"#,
    )
    .bind(project)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(user)
}

/// A connected custom probe of `project` that says it runs `reported`.
pub(super) async fn probe(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    reported: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Probe"
             (version, "projectId", key, name, slug, "probeVersion", "connectionStatus",
              "lastAlive", "reportedVersion", "isGlobalProbe")
           VALUES (1, $1, $2, $3, $2, '1.0.0', 'connected', NOW(), $4, FALSE) RETURNING _id"#,
    )
    .bind(project)
    .bind(format!("probe-{}", Uuid::new_v4().simple()))
    .bind(name)
    .bind(reported)
    .fetch_one(pool)
    .await
}

pub(super) async fn owned_by(
    pool: &PgPool,
    project: Uuid,
    probe: Uuid,
    user: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "ProbeOwnerUser" (version, "projectId", "probeId", "userId") VALUES (1, $1, $2, $3)"#,
    )
    .bind(project)
    .bind(probe)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(())
}

/// The subjects of the emails written to `email`, oldest first, once every notice on its way is
/// sent.
async fn emails_to(pool: &PgPool, email: &str) -> Result<Vec<String>, sqlx::Error> {
    notices_on_their_way::finish().await;
    sqlx::query_scalar(
        r#"SELECT subject FROM "EmailLog" WHERE "toEmail" = $1 ORDER BY "createdAt""#,
    )
    .bind(email)
    .fetch_all(pool)
    .await
}

async fn notified_for(pool: &PgPool, probe: Uuid) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "majorVersionBehindNotifiedFor" FROM "Probe" WHERE _id = $1"#)
        .bind(probe)
        .fetch_one(pool)
        .await
}

const SUBJECT: &str = "[Probe Update Available] Edge is 2 major releases behind OneUptime";

/// A probe two major releases behind has its owner told by email - though the setting for it
/// did not exist when they joined - and one nobody owns the project's owners. Neither is told
/// of again the next day, nor is a probe within the server's major release. Once OneUptime
/// moves to another major release a probe still behind is told of again, and one updated has
/// what was told forgotten.
#[tokio::test]
async fn a_probes_owners_are_told_once_of_each_major_release_it_is_behind() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    let ben = person(&pool, project.id, project.members, "ben@example.com").await?;
    person(&pool, project.id, project.members, "cam@example.com").await?;
    let edge = probe(&pool, project.id, "Edge", Some("16.4.0")).await?;
    owned_by(&pool, project.id, edge, ben).await?;
    let unowned = probe(&pool, project.id, "Attic", None).await?;
    let current = probe(&pool, project.id, "Lab", Some("18.0.0")).await?;
    let deps = server(&pool, "18.1.0").await?;

    let result = run_job(&deps, PROBE_MAJOR_RELEASE_JOB_NAME, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 3, "{}", result.summary);
    assert_eq!(emails_to(&pool, "ben@example.com").await?, [SUBJECT]);
    // Says no release: older than the first that says one.
    assert_eq!(
        emails_to(&pool, "ana@example.com").await?,
        ["[Probe Update Available] Attic is at least 1 major release behind OneUptime"]
    );
    assert!(emails_to(&pool, "cam@example.com").await?.is_empty());
    assert_eq!(notified_for(&pool, edge).await?, Some(18));
    assert_eq!(notified_for(&pool, unowned).await?, Some(18));
    assert_eq!(notified_for(&pool, current).await?, None);
    let setting: bool = sqlx::query_scalar(
        r#"SELECT "alertByEmail" FROM "UserNotificationSetting"
           WHERE "userId" = $1 AND "eventType" = $2"#,
    )
    .bind(ben)
    .bind(EVENT_PROBE_MAJOR_RELEASE_BEHIND)
    .fetch_one(&pool)
    .await?;
    assert!(setting);

    // The next day: told already.
    let tomorrow = Utc::now() + ChronoDuration::days(1);
    let run =
        notify_probes_major_release_behind(&deps, "18.1.0", tomorrow, &JobDeadline::none()).await?;
    assert_eq!((run.read, run.told, run.forgotten), (3, 0, 0), "{run:?}");

    // OneUptime 19: the probe still behind is told of again; the one updated to it is not.
    sqlx::query(r#"UPDATE "Probe" SET "reportedVersion" = '19.0.0' WHERE _id = $1"#)
        .bind(unowned)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DELETE FROM "ProbeOwnerUser" WHERE "probeId" = $1"#)
        .bind(current)
        .execute(&pool)
        .await?;
    let later = tomorrow + ChronoDuration::days(1);
    let run =
        notify_probes_major_release_behind(&deps, "19.0.0", later, &JobDeadline::none()).await?;
    assert_eq!((run.read, run.told, run.forgotten), (3, 2, 1), "{run:?}");
    assert_eq!(
        emails_to(&pool, "ben@example.com").await?,
        [
            SUBJECT,
            "[Probe Update Available] Edge is 3 major releases behind OneUptime"
        ]
    );
    assert_eq!(notified_for(&pool, edge).await?, Some(19));
    assert_eq!(notified_for(&pool, unowned).await?, None);
    assert_eq!(notified_for(&pool, current).await?, Some(19));
    Ok(())
}

/// A test build is compared with no probe: nobody is told, and nothing is forgotten.
#[tokio::test]
async fn a_test_build_tells_nobody_and_forgets_nothing() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    let edge = probe(&pool, project.id, "Edge", Some("16.4.0")).await?;
    sqlx::query(r#"UPDATE "Probe" SET "majorVersionBehindNotifiedFor" = 17 WHERE _id = $1"#)
        .bind(edge)
        .execute(&pool)
        .await?;
    let deps = server(&pool, "18.1.0-test").await?;
    let result = run_job(&deps, PROBE_MAJOR_RELEASE_JOB_NAME, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 0, "{}", result.summary);
    assert!(emails_to(&pool, "ana@example.com").await?.is_empty());
    assert_eq!(notified_for(&pool, edge).await?, Some(17));
    Ok(())
}

/// The owners a run that stopped part way left to be told are told by the next run, exactly
/// them; a notice of a probe updated since tells nobody.
#[tokio::test]
async fn owners_a_stopped_run_left_are_told_by_the_next_run() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    let ben = person(&pool, project.id, project.members, "ben@example.com").await?;
    let cam = person(&pool, project.id, project.members, "cam@example.com").await?;
    let edge = probe(&pool, project.id, "Edge", Some("16.4.0")).await?;
    let updated = probe(&pool, project.id, "Lab", Some("18.1.0")).await?;
    let now = Utc::now();
    // The run took both probes, told cam of Edge, and stopped.
    sqlx::query(r#"UPDATE "Probe" SET "majorVersionBehindNotifiedFor" = 18"#)
        .execute(&pool)
        .await?;
    for (probe, user, status) in [
        (edge, cam, "Sent"),
        (edge, ben, "Pending"),
        (updated, ben, "Pending"),
    ] {
        delivery(
            &pool,
            project.id,
            probe,
            user,
            status,
            now - ChronoDuration::minutes(10),
        )
        .await?;
    }

    let deps = server(&pool, "18.1.0").await?;
    let run =
        notify_probes_major_release_behind(&deps, "18.1.0", now, &JobDeadline::none()).await?;
    assert_eq!((run.taken_up, run.told), (1, 0), "{run:?}");
    assert_eq!(emails_to(&pool, "ben@example.com").await?, [SUBJECT]);
    assert!(emails_to(&pool, "cam@example.com").await?.is_empty());
    let standing: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "eventId", status FROM "OwnerNotificationDelivery" WHERE "userId" = $1"#,
    )
    .bind(ben)
    .fetch_all(&pool)
    .await?;
    assert!(standing.contains(&(edge, "Sent".to_string())));
    assert!(standing.contains(&(updated, "Failed".to_string())));
    Ok(())
}

async fn delivery(
    pool: &PgPool,
    project: Uuid,
    probe: Uuid,
    user: Uuid,
    status: &str,
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
             (version, "projectId", kind, "resourceId", "eventId", occurrence, "userId",
              "isProjectOwner", status, attempts, "attemptedAt", "feedStatus")
           VALUES (1, $1, $2, $3, $3, 20000, $4, FALSE, $5, 1, $6, 'NotWritten')"#,
    )
    .bind(project)
    .bind(PROBE_MAJOR_RELEASE_DELIVERY_KIND)
    .bind(probe)
    .bind(user)
    .bind(status)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}
