//! `Probe:UpdateConnectionStatus` run as the worker runs it on a database with the schema a new
//! installation has: when a probe stops answering, and when it answers again, each of its
//! monitors says whether anything checks it still, and the people it belongs to are told.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_admin::global_probes_behind::{DevicePollCapacity, DevicePollCapacitySource};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_jobs::PgJobQueue;
use ou_notifications::email::EmailMessage;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::monitors::{tell_owners_of_waiting_devices, DevicePollsBehind};
use ou_workers::node_dates::dates_in_timezones;
use ou_workers::user_notifications::UserNotificationService;
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

use super::fixtures::{deps, has_been_up, mail_to, run_job, server_email, Mailbox, TestResult};
use super::probe_major_release::{owned_by, person, probe, team};

const JOB: &str = "Probe:UpdateConnectionStatus";
const MONITORS_OF_A_PROBE: &str = "Send monitor notification when probe status changes";
const PROBE_STATUS: &str =
    "Send probe status changed notification when I am the owner of the probe";

/// A project, and a server at app.example.com whose emails `mailbox` keeps.
struct Lab {
    pool: PgPool,
    deps: ExecutorDeps,
    cache: Arc<LocalCacheBackend>,
    mailbox: Arc<Mailbox>,
    project: Uuid,
    members: Uuid,
    operational: Uuid,
}

impl Lab {
    async fn new(pool: PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        let mailbox = Arc::new(Mailbox::default());
        let (deps, cache) = deps(&pool, Vec::new());
        let deps = deps
            .with_env(EnvSource::from_pairs([
                ("HTTP_PROTOCOL", "https"),
                ("HOST", "app.example.com"),
            ]))
            .with_mail_service(mail_to(&pool, &mailbox));
        has_been_up(&deps).await?;
        server_email(&pool).await?;
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Acme', $1) RETURNING _id"#,
        )
        .bind(format!("acme-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
        let members = team(&pool, project, "Members").await?;
        let operational: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
               VALUES (1, $1, 'Operational', 'operational', '#00ff00', TRUE, 1) RETURNING _id"#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        Ok(Self {
            pool,
            deps,
            cache,
            mailbox,
            project,
            members,
            operational,
        })
    }

    /// A website of the project's, checked by each of `probes` that is switched on for it.
    async fn monitor(&self, name: &str, probes: &[(Uuid, bool)]) -> Result<Uuid, sqlx::Error> {
        let monitor: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               VALUES (1, $1, $2, $3, 'Website', $4) RETURNING _id"#,
        )
        .bind(self.project)
        .bind(name)
        .bind(format!("monitor-{}", Uuid::new_v4().simple()))
        .bind(self.operational)
        .fetch_one(&self.pool)
        .await?;
        for (probe, is_enabled) in probes {
            sqlx::query(
                r#"INSERT INTO "MonitorProbe" (version, "projectId", "probeId", "monitorId", "isEnabled")
                   VALUES (1, $1, $2, $3, $4)"#,
            )
            .bind(self.project)
            .bind(probe)
            .bind(monitor)
            .bind(is_enabled)
            .execute(&self.pool)
            .await?;
        }
        Ok(monitor)
    }

    /// The probe answers now.
    async fn answers(&self, probe: Uuid) -> Result<(), sqlx::Error> {
        self.last_heard_from(probe, 0).await
    }

    /// The probe has not answered for a quarter of an hour.
    async fn goes_silent(&self, probe: Uuid) -> Result<(), sqlx::Error> {
        self.last_heard_from(probe, 15).await
    }

    async fn last_heard_from(&self, probe: Uuid, minutes_ago: i32) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "Probe" SET "lastAlive" = NOW() - make_interval(mins => $2) WHERE _id = $1"#,
        )
        .bind(probe)
        .bind(minutes_ago)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The monitors that say that nothing checks them, by name.
    async fn not_monitored(&self) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT name FROM "Monitor" WHERE "isAllProbesDisconnectedFromThisMonitor" ORDER BY name"#,
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Whom `monitor` belongs to.
    async fn is_owned_by(&self, monitor: Uuid, user: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "MonitorOwnerUser" (version, "projectId", "monitorId", "userId")
               VALUES (1, $1, $2, $3)"#,
        )
        .bind(self.project)
        .bind(monitor)
        .bind(user)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn is_told_of(&self, user: Uuid, event: &str) -> Result<(), sqlx::Error> {
        UserNotificationService::ensure_default_email_notification_setting(
            &self.pool,
            self.project,
            user,
            event,
        )
        .await
    }

    /// What was written to `email` since the last look: each email's subject and text.
    fn emails_to(&self, email: &str) -> Vec<(String, String)> {
        let mut sent = self.mailbox.sent.lock();
        let (theirs, others): (Vec<EmailMessage>, Vec<EmailMessage>) = std::mem::take(&mut *sent)
            .into_iter()
            .partition(|message| message.to == email);
        *sent = others;
        theirs
            .into_iter()
            .map(|message| (message.subject, message.html))
            .collect()
    }
}

/// Alpha goes, then beta, then both are back: a monitor says that nothing checks it as soon as
/// the last probe that is switched on for it is gone, and no longer once one is back.
#[tokio::test]
async fn a_monitor_says_when_none_of_its_probes_answers() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lab = Lab::new(pool).await?;
    let alpha = probe(&lab.pool, lab.project, "alpha", None).await?;
    let beta = probe(&lab.pool, lab.project, "beta", None).await?;
    lab.monitor("only alpha", &[(alpha, true)]).await?;
    lab.monitor("both", &[(alpha, true), (beta, true)]).await?;
    lab.monitor("alpha switched off", &[(alpha, false), (beta, true)])
        .await?;

    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    assert!(lab.not_monitored().await?.is_empty());

    lab.goes_silent(alpha).await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    assert_eq!(lab.not_monitored().await?, ["only alpha"]);

    lab.goes_silent(beta).await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    assert_eq!(
        lab.not_monitored().await?,
        ["alpha switched off", "both", "only alpha"]
    );

    lab.answers(alpha).await?;
    lab.answers(beta).await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    assert!(lab.not_monitored().await?.is_empty());
    Ok(())
}

/// While OneUptime was down no probe could report to it, so none is called disconnected in the
/// first minutes after; one that is still silent then is. A server without Valkey waits as well.
#[tokio::test]
async fn after_a_downtime_the_probes_get_time_to_report_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lab = Lab::new(pool).await?;
    let ran = "probe-connection-status-ticked-recently";
    lab.cache.delete(ran).await?;
    let alpha = probe(&lab.pool, lab.project, "alpha", None).await?;
    lab.monitor("shop", &[(alpha, true)]).await?;
    lab.goes_silent(alpha).await?;

    for _ in 0..2 {
        run_job(&lab.deps, JOB, JobDeadline::none()).await?;
        assert!(lab.not_monitored().await?.is_empty());
    }

    let wait = "probe-connection-status-disconnect-grace";
    lab.cache.delete(wait).await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    assert_eq!(lab.not_monitored().await?, ["shop"]);
    Ok(())
}

/// OneUptime Cloud looks after its global probes itself: the monitors of one keep what they say.
/// On any other server a global probe is a probe like the others.
#[tokio::test]
async fn a_monitor_on_a_global_probe_says_so_only_where_billing_is_off() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lab = Lab::new(pool).await?;
    let global = probe(&lab.pool, lab.project, "global", None).await?;
    sqlx::query(r#"UPDATE "Probe" SET "isGlobalProbe" = TRUE, "projectId" = NULL WHERE _id = $1"#)
        .bind(global)
        .execute(&lab.pool)
        .await?;
    lab.monitor("shop", &[(global, true)]).await?;

    let cloud = lab.deps.clone().with_billing_enabled(true);
    lab.goes_silent(global).await?;
    run_job(&cloud, JOB, JobDeadline::none()).await?;
    assert!(lab.not_monitored().await?.is_empty());

    lab.answers(global).await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    lab.goes_silent(global).await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    assert_eq!(lab.not_monitored().await?, ["shop"]);
    Ok(())
}

/// A server before this one left one monitor marked although its probe answers, and one unmarked
/// although its probe is gone: the first run puts both right, and tells nobody.
#[tokio::test]
async fn a_mark_that_was_left_behind_is_put_right() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lab = Lab::new(pool).await?;
    let ada = person(&lab.pool, lab.project, lab.members, "ada@example.com").await?;
    lab.is_told_of(ada, MONITORS_OF_A_PROBE).await?;
    let answering = probe(&lab.pool, lab.project, "answering", None).await?;
    let gone = probe(&lab.pool, lab.project, "gone", None).await?;
    sqlx::query(
        r#"UPDATE "Probe" SET "connectionStatus" = 'disconnected',
                  "lastAlive" = NOW() - make_interval(days => 2) WHERE _id = $1"#,
    )
    .bind(gone)
    .execute(&lab.pool)
    .await?;
    let marked = lab.monitor("marked", &[(answering, true)]).await?;
    let unmarked = lab.monitor("unmarked", &[(gone, true)]).await?;
    for monitor in [marked, unmarked] {
        lab.is_owned_by(monitor, ada).await?;
    }
    let mark = |is_marked: bool| {
        sqlx::query(
            r#"UPDATE "Monitor" SET "isAllProbesDisconnectedFromThisMonitor" = $2 WHERE _id = $1"#,
        )
        .bind(marked)
        .bind(is_marked)
        .execute(&lab.pool)
    };
    mark(true).await?;
    assert_eq!(lab.not_monitored().await?, ["marked"]);

    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    assert_eq!(lab.not_monitored().await?, ["unmarked"]);
    assert!(lab.emails_to("ada@example.com").is_empty());

    // Every monitor is read for this, so it is done once an hour.
    mark(true).await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    assert_eq!(lab.not_monitored().await?, ["marked", "unmarked"]);
    lab.cache.delete("monitor-probe-flags-compared").await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    assert_eq!(lab.not_monitored().await?, ["unmarked"]);
    Ok(())
}

/// Ada owns two monitors and Ben the project: a probe that goes takes down both of hers and one
/// that nobody owns. Each gets one message, with their own monitors, and one more when the probe
/// is back.
#[tokio::test]
async fn people_get_one_message_about_all_their_monitors_of_a_probe() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lab = Lab::new(pool).await?;
    let owners = team(&lab.pool, lab.project, "Owners").await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, "isBlockPermission")
           VALUES (1, $1, $2, 'ProjectOwner', FALSE)"#,
    )
    .bind(lab.project)
    .bind(owners)
    .execute(&lab.pool)
    .await?;
    let ada = person(&lab.pool, lab.project, lab.members, "ada@example.com").await?;
    let ben = person(&lab.pool, lab.project, owners, "ben@example.com").await?;
    for user in [ada, ben] {
        lab.is_told_of(user, MONITORS_OF_A_PROBE).await?;
    }
    let alpha = probe(&lab.pool, lab.project, "alpha", None).await?;
    let beta = probe(&lab.pool, lab.project, "beta", None).await?;
    let api = lab.monitor("API", &[(alpha, true)]).await?;
    let website = lab.monitor("Website", &[(alpha, true)]).await?;
    lab.monitor("Nightly jobs", &[(alpha, true)]).await?;
    let on_both = lab
        .monitor("Checkout", &[(alpha, true), (beta, true)])
        .await?;
    for monitor in [api, website, on_both] {
        lab.is_owned_by(monitor, ada).await?;
    }

    lab.goes_silent(alpha).await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    let to_ada = lab.emails_to("ada@example.com");
    assert_eq!(to_ada.len(), 1, "{to_ada:?}");
    let (subject, text) = &to_ada[0];
    assert_eq!(
        subject,
        "[Probe Disconnected] alpha: 2 monitors not being monitored"
    );
    let monitors = format!("https://app.example.com/dashboard/{}/monitors", lab.project);
    for part in [
        "API".to_string(),
        "Website".to_string(),
        format!("{monitors}/{api}"),
        format!("{monitors}/probe-disconnected?"),
        "because you are an owner of these monitors".to_string(),
    ] {
        assert!(text.contains(&part), "{part} is not in {text}");
    }
    for part in ["Nightly jobs", "Checkout"] {
        assert!(!text.contains(part), "{part} is in {text}");
    }
    let to_ben = lab.emails_to("ben@example.com");
    assert_eq!(to_ben.len(), 1, "{to_ben:?}");
    let (subject, text) = &to_ben[0];
    assert_eq!(
        subject,
        "[Probe Disconnected] alpha: 1 monitor not being monitored"
    );
    assert!(text.contains("Nightly jobs"), "{text}");
    assert!(
        text.contains("because no owners have been added to these monitors"),
        "{text}"
    );

    // Nothing changed since: nobody is told again.
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    assert!(lab.mailbox.sent.lock().is_empty());

    lab.answers(alpha).await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    let subjects = |email: &str| -> Vec<String> {
        lab.emails_to(email)
            .into_iter()
            .map(|(subject, _)| subject)
            .collect()
    };
    assert_eq!(
        subjects("ada@example.com"),
        ["[Probe Connected] alpha: 2 monitors being monitored again"]
    );
    assert_eq!(
        subjects("ben@example.com"),
        ["[Probe Connected] alpha: 1 monitor being monitored again"]
    );
    Ok(())
}

/// The owners of a probe that stops answering are led to its page, and read since when in their
/// own time zone and on their own clock, or in six time zones when they chose none.
#[tokio::test]
async fn a_probes_owners_are_led_to_its_page_and_read_since_when() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lab = Lab::new(pool).await?;
    let ada = person(&lab.pool, lab.project, lab.members, "ada@example.com").await?;
    let cem = person(&lab.pool, lab.project, lab.members, "cem@example.com").await?;
    sqlx::query(
        r#"UPDATE "User" SET "timezone" = 'Europe/Berlin', "clockFormat" = '24-hour' WHERE _id = $1"#,
    )
    .bind(ada)
    .execute(&lab.pool)
    .await?;
    let alpha = probe(&lab.pool, lab.project, "alpha", None).await?;
    for user in [ada, cem] {
        lab.is_told_of(user, PROBE_STATUS).await?;
        owned_by(&lab.pool, lab.project, alpha, user).await?;
    }

    lab.goes_silent(alpha).await?;
    let last_alive: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "lastAlive" FROM "Probe" WHERE _id = $1"#)
            .bind(alpha)
            .fetch_one(&lab.pool)
            .await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;

    let page = format!(
        "https://app.example.com/dashboard/{}/monitors/settings/probes/{alpha}",
        lab.project
    );
    for (email, since) in [
        (
            "ada@example.com",
            dates_in_timezones(last_alive, &["Europe/Berlin"], false),
        ),
        ("cem@example.com", dates_in_timezones(last_alive, &[], true)),
    ] {
        let emails = lab.emails_to(email);
        assert_eq!(emails.len(), 1, "{email}: {emails:?}");
        let (subject, text) = &emails[0];
        assert_eq!(subject, "[Probe Disconnected] alpha");
        assert!(text.contains(&page), "{page} is not in {text}");
        for date in &since {
            assert!(text.contains(date), "{date} is not in {text}");
        }
    }
    Ok(())
}

/// A probe that polls a tenth of what its devices need, until it polls 45 of them at once.
struct TooSlow;

#[async_trait]
impl DevicePollCapacitySource for TooSlow {
    async fn capacity(&self, _probe: Uuid) -> Option<DevicePollCapacity> {
        Some(DevicePollCapacity {
            is_catching_up: false,
            device_count: 500,
            polls_per_minute: 10.0,
            polls_due_per_minute: 100.0,
            suggested_copies: Some(1),
            suggested_polls_at_once_each: Some(45),
        })
    }
}

/// Issue #17641: while a probe is behind, the monitors of its devices wait and page nobody. Its
/// owners are told once each time that it falls behind; those of a global probe never are, who
/// runs the server hears of it.
#[tokio::test]
async fn the_owners_of_a_probe_that_is_behind_are_told_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lab = Lab::new(pool).await?;
    let ada = person(&lab.pool, lab.project, lab.members, "ada@example.com").await?;
    let alpha = probe(&lab.pool, lab.project, "alpha", None).await?;
    lab.is_told_of(ada, PROBE_STATUS).await?;
    owned_by(&lab.pool, lab.project, alpha, ada).await?;

    let now = Utc::now();
    let behind = |minutes| DevicePollsBehind {
        probe_id: alpha,
        since: now - Duration::minutes(minutes),
        behind_by: Some("6 minutes".to_string()),
        waiting_devices: 3,
    };
    for (since, emails) in [(90, 1), (90, 0), (10, 1), (10, 0)] {
        tell_owners_of_waiting_devices(&lab.deps, &TooSlow, &[behind(since)]).await;
        let sent = lab.emails_to("ada@example.com");
        assert_eq!(sent.len(), emails, "{since}: {sent:?}");
        for (subject, text) in sent {
            assert_eq!(subject, "[Probe Behind] alpha");
            for said in [
                "3 of its network devices have gone longer than three polling intervals",
                "because the probe is behind by 6 minutes.",
                "set PROBE_NETWORK_DEVICE_POLL_CONCURRENCY to 45 on the probe and restart it.",
            ] {
                assert!(text.contains(said), "{said} is not in {text}");
            }
        }
    }

    sqlx::query(r#"UPDATE "Probe" SET "isGlobalProbe" = TRUE WHERE _id = $1"#)
        .bind(alpha)
        .execute(&lab.pool)
        .await?;
    tell_owners_of_waiting_devices(&lab.deps, &TooSlow, &[behind(1)]).await;
    assert!(lab.emails_to("ada@example.com").is_empty());
    Ok(())
}
