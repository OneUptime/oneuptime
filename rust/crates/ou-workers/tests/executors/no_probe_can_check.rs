//! `Monitor:SayWhetherAProbeCanCheck` run as the worker runs it: a synthetic monitor that none of
//! its probes can check says why, and its owners are told once when that starts and once when it
//! ends (#16934).

use super::fixtures::{deps, mail_to, server_email, Mailbox, TestResult};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_jobs::EnqueueJob;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::monitors::{
    checked_again_job, no_probe_can_check_job, no_probe_can_ping_job,
};
use ou_workers::{register_executors, ExecutorDeps, WorkerRuntime};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Runs a queued job as the worker does, and answers how many monitors it changed.
pub(super) async fn run(
    deps: &ExecutorDeps,
    job: EnqueueJob,
) -> Result<u64, Box<dyn std::error::Error>> {
    let (_, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, deps);
    let name = job.payload["jobName"].as_str().ok_or("a job's name")?;
    let spec = *registry
        .extra_jobs()
        .iter()
        .find(|spec| spec.name == name)
        .ok_or("the worker knows the job")?;
    let ctx = WorkerJobContext::new(name, spec.queue, job.payload.clone(), JobDeadline::none());
    Ok(registry
        .resolve(spec)
        .execute(spec, &ctx)
        .await?
        .records_processed)
}

/// Someone in a team of the project, whose verified address is `email` and who has the emails
/// about their probes on, as everyone does until they turn them off.
pub(super) async fn person(pool: &PgPool, project: Uuid, email: &str) -> Result<Uuid, sqlx::Error> {
    let team: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug) VALUES (1, $1, $2, $2) RETURNING _id"#,
    )
    .bind(project)
    .bind(email)
    .fetch_one(pool)
    .await?;
    let user: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, slug) VALUES (1, $1, $1) RETURNING _id"#,
    )
    .bind(email)
    .fetch_one(pool)
    .await?;
    for statement in [
        r#"INSERT INTO "UserEmail" (version, "projectId", "userId", email, "isVerified", "verificationCode")
           SELECT 1, $1, _id, email, TRUE, '000000' FROM "User" WHERE _id = $2 AND $3::uuid IS NOT NULL"#,
        r#"INSERT INTO "TeamMember" (version, "projectId", "userId", "teamId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, TRUE)"#,
        r#"INSERT INTO "UserNotificationSetting" (version, "projectId", "userId", "eventType", "alertByEmail")
           SELECT 1, $1, $2, 'Send monitor notification when no probes are monitoring the monitor', TRUE WHERE $3::uuid IS NOT NULL"#,
    ] {
        sqlx::query(statement)
            .bind(project)
            .bind(user)
            .bind(team)
            .execute(pool)
            .await?;
    }
    Ok(user)
}

/// A synthetic monitor owned by `owner`, checked by a probe that was last handed it at `handed`.
pub(super) async fn monitor(
    pool: &PgPool,
    project: Uuid,
    owner: Uuid,
    handed: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    let status: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority)
           VALUES (1, $1, 'Operational', 'operational', '#00ff00', 1) RETURNING _id"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let monitor: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'Checkout', 'checkout', 'Synthetic Monitor', $2) RETURNING _id"#,
    )
    .bind(project)
    .bind(status)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorOwnerUser" (version, "projectId", "monitorId", "userId")
           VALUES (1, $1, $2, $3)"#,
    )
    .bind(project)
    .bind(monitor)
    .bind(owner)
    .execute(pool)
    .await?;
    let probe: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Probe" (version, key, name, slug, "probeVersion", "isGlobalProbe")
           VALUES (1, $1, 'Probe', $1, '1.0.0', TRUE) RETURNING _id"#,
    )
    .bind(format!("probe-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" (version, "projectId", "probeId", "monitorId", "lastPingAt", "nextPingAt")
           VALUES (1, $1, $2, $3, $4, $4)"#,
    )
    .bind(project)
    .bind(probe)
    .bind(monitor)
    .bind(handed)
    .execute(pool)
    .await?;
    Ok(monitor)
}

async fn says(pool: &PgPool, monitor: Uuid) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "noProbeCanCheckReason" FROM "Monitor" WHERE _id = $1"#)
        .bind(monitor)
        .fetch_one(pool)
        .await
}

/// A project with a monitor that Ben owns, and the worker that tells him by email.
struct Acme {
    project: Uuid,
    unchecked: Uuid,
    deps: ExecutorDeps,
    mailbox: Arc<Mailbox>,
}

impl Acme {
    /// The monitor was last handed to a probe 20 minutes before `now`.
    async fn new(pool: &PgPool, now: DateTime<Utc>) -> Result<Self, Box<dyn std::error::Error>> {
        let project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Acme', 'acme') RETURNING _id"#,
        )
        .fetch_one(pool)
        .await?;
        let ben = person(pool, project, "ben@example.com").await?;
        person(pool, project, "cam@example.com").await?;
        let unchecked = monitor(pool, project, ben, now - ChronoDuration::minutes(20)).await?;
        let mailbox = Arc::new(Mailbox::default());
        server_email(pool).await?;
        Ok(Self {
            project,
            unchecked,
            deps: deps(pool, Vec::new())
                .0
                .with_mail_service(mail_to(pool, &mailbox)),
            mailbox,
        })
    }

    /// Whom each email went to, and its subject.
    fn sent(&self) -> Vec<(String, String)> {
        self.mailbox
            .sent
            .lock()
            .iter()
            .map(|email| (email.to.clone(), email.subject.clone()))
            .collect()
    }
}

fn told(subject: &str) -> (String, String) {
    ("ben@example.com".to_string(), subject.to_string())
}

#[tokio::test]
async fn a_monitor_no_probe_can_check_says_why_and_tells_its_owners_once() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let acme = Acme::new(&pool, now).await?;
    let (project, unchecked, deps) = (acme.project, acme.unchecked, &acme.deps);

    // A probe was handed the monitor after the check-in that found no browser: it is checked.
    let stale = no_probe_can_check_job(&[unchecked], "No browser.", now - ChronoDuration::hours(1));
    assert_eq!(run(deps, stale).await?, 0);
    assert_eq!(says(&pool, unchecked).await?, None);

    let first = no_probe_can_check_job(&[unchecked], "No browser.", now);
    assert_eq!(run(deps, first).await?, 1);
    assert_eq!(
        says(&pool, unchecked).await?.as_deref(),
        Some("No browser.")
    );
    assert_eq!(acme.sent(), [told("[Monitor Not Checked] Checkout")]);

    // Another reason is what the page says now, and no news.
    let second = no_probe_can_check_job(&[unchecked], "No answer.", now);
    assert_eq!(run(deps, second).await?, 0);
    assert_eq!(says(&pool, unchecked).await?.as_deref(), Some("No answer."));

    for changed in [1, 0] {
        assert_eq!(run(deps, checked_again_job(&[unchecked])).await?, changed);
        assert_eq!(says(&pool, unchecked).await?, None);
    }
    assert_eq!(
        acme.sent(),
        [
            told("[Monitor Not Checked] Checkout"),
            told("[Monitor Checked Again] Checkout"),
        ]
    );
    let email = acme.mailbox.sent.lock().first().cloned();
    let email = email.ok_or("an email")?;
    let link = format!("/dashboard/{project}/monitors/{unchecked}");
    for part in ["No browser.", "its status is the last one recorded", &link] {
        assert!(format!("{email:?}").contains(part), "{part}: {email:?}");
    }
    Ok(())
}

/// One that is pinged is handed to its probe all the while, which says nothing of whether the probe
/// can check it (#17751).
#[tokio::test]
async fn a_monitor_no_probe_can_ping_says_why_while_it_is_handed_out() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::new(&pool, Utc::now()).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "monitorType" = 'Ping'"#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "MonitorProbe" SET "lastPingAt" = now() + interval '1 minute'"#)
        .execute(&pool)
        .await?;
    let job = no_probe_can_ping_job(acme.unchecked, "It has no CAP_NET_RAW.");
    assert_eq!(run(&acme.deps, job).await?, 1);
    let says = says(&pool, acme.unchecked).await?;
    assert_eq!(says.as_deref(), Some("It has no CAP_NET_RAW."));
    assert_eq!(acme.sent(), [told("[Monitor Not Checked] Checkout")]);
    let email = acme.mailbox.sent.lock().first().cloned();
    let email = format!("{:?}", email.ok_or("an email")?);
    let why = "Its probes cannot send pings. It has no CAP_NET_RAW.";
    assert!(email.contains(why), "{email}");
    Ok(())
}

/// Who is told is read before the monitor says anything (#17806). When that fails, the probe's
/// next check-in names the monitor again, and its owners are told then: that no probe can check
/// it, and that one does again.
#[tokio::test]
async fn owners_that_cannot_be_read_are_told_at_the_next_check_in() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let acme = Acme::new(&pool, now).await?;
    let monitors = [acme.unchecked];
    let mut so_far = Vec::new();
    for (job, subject) in [
        (
            no_probe_can_check_job(&monitors, "No browser.", now),
            "[Monitor Not Checked] Checkout",
        ),
        (
            checked_again_job(&monitors),
            "[Monitor Checked Again] Checkout",
        ),
    ] {
        let said = says(&pool, acme.unchecked).await?;
        sqlx::query(r#"ALTER TABLE "MonitorOwnerUser" RENAME TO "NotReadable""#)
            .execute(&pool)
            .await?;
        assert!(run(&acme.deps, job.clone()).await.is_err(), "{subject}");
        sqlx::query(r#"ALTER TABLE "NotReadable" RENAME TO "MonitorOwnerUser""#)
            .execute(&pool)
            .await?;
        assert_eq!(says(&pool, acme.unchecked).await?, said, "{subject}");
        assert_eq!(acme.sent(), so_far, "{subject}");

        assert_eq!(run(&acme.deps, job).await?, 1, "{subject}");
        assert_ne!(says(&pool, acme.unchecked).await?, said, "{subject}");
        so_far.push(told(subject));
        assert_eq!(acme.sent(), so_far, "{subject}");
    }
    Ok(())
}
