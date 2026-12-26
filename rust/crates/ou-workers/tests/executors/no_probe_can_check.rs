//! `Monitor:SayWhetherAProbeCanCheck` run as the worker runs it: a synthetic monitor that none of
//! its probes can check says why, and its owners are told once when that starts and once when it
//! ends (#16934).

use super::fixtures::{deps, mail_to, run_waiting_jobs, server_email, Mailbox, TestResult};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_jobs::EnqueueJob;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::monitors::{
    checked_again_job, no_probe_can_check_job, NO_PROBE_NOTICE_JOB_NAME,
};
use ou_workers::{register_executors, ExecutorDeps, WorkerRuntime};
use sqlx::PgPool;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use uuid::Uuid;

/// Runs a queued job as the worker does, until what it tells people is sent, and answers how many
/// monitors it changed.
pub(super) async fn run(
    deps: &ExecutorDeps,
    job: EnqueueJob,
) -> Result<u64, Box<dyn std::error::Error>> {
    let changed = start(deps, job).await?;
    let (_, failed) = run_waiting_jobs(deps, NO_PROBE_NOTICE_JOB_NAME).await?;
    if !failed.is_empty() {
        return Err(failed.join("; ").into());
    }
    Ok(changed)
}

/// [`run`], with what it tells people still on its way, or still owed.
pub(super) async fn start(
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
    let result = registry.resolve(spec).execute(spec, &ctx).await?;
    Ok(result.records_processed)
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

pub(super) async fn says(pool: &PgPool, monitor: Uuid) -> Result<Option<String>, sqlx::Error> {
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

/// What the owners are owed is written down with what the monitor says (#17806). The database fails
/// as they are to be told, then the mail server does: a later run tells them, once, that no probe
/// can check it, and that one does again.
#[tokio::test]
async fn owners_who_could_not_be_told_are_told_by_a_later_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let acme = Acme::new(&pool, now).await?;
    let monitors = [acme.unchecked];
    let tell = || run_waiting_jobs(&acme.deps, NO_PROBE_NOTICE_JOB_NAME);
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
        assert_eq!(start(&acme.deps, job.clone()).await?, 1, "{subject}");
        sqlx::query(r#"ALTER TABLE "MonitorOwnerUser" RENAME TO "NotReadable""#)
            .execute(&pool)
            .await?;
        assert_eq!(tell().await?.1.len(), 1, "{subject}");
        sqlx::query(r#"ALTER TABLE "NotReadable" RENAME TO "MonitorOwnerUser""#)
            .execute(&pool)
            .await?;
        acme.mailbox.is_away.store(true, Ordering::Relaxed);
        assert_eq!(tell().await?.1.len(), 1, "{subject}");
        acme.mailbox.is_away.store(false, Ordering::Relaxed);
        assert_eq!(acme.sent(), so_far, "{subject}");

        so_far.push(told(subject));
        assert_eq!(tell().await?, (1, Vec::new()), "{subject}");
        // The next check-in names it again: it says so already.
        assert_eq!(run(&acme.deps, job).await?, 0, "{subject}");
        assert_eq!(acme.sent(), so_far, "{subject}");
    }
    Ok(())
}

/// A monitor that a probe checks again before its owners could be told is not told of as one that
/// no probe can check.
#[tokio::test]
async fn what_is_no_longer_so_of_a_monitor_is_not_told() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let acme = Acme::new(&pool, now).await?;
    let monitors = [acme.unchecked];
    let unchecked = no_probe_can_check_job(&monitors, "No browser.", now);
    assert_eq!(start(&acme.deps, unchecked).await?, 1);
    assert_eq!(run(&acme.deps, checked_again_job(&monitors)).await?, 1);
    assert_eq!(acme.sent(), [told("[Monitor Checked Again] Checkout")]);
    Ok(())
}
