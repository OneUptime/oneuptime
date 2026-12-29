//! `Probe:UpdateConnectionStatus` run as the worker runs it on a database with the schema a new
//! installation has: when a probe stops answering, and when it answers again, each of its
//! monitors says whether anything checks it still, and the people it belongs to are told, each of
//! them once, also when something fails on the way (#17768).

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_admin::global_probes_behind::{DevicePollCapacity, DevicePollCapacitySource};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_notifications::email::EmailMessage;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::monitors::{tell_owners_of_waiting_devices, DevicePollsBehind};
use ou_workers::node_dates::dates_in_timezones;
use ou_workers::user_notifications::UserNotificationService;
use ou_workers::{notices_on_their_way, ExecutorDeps};
use serde_json::Value;
use sqlx::PgPool;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use uuid::Uuid;

use super::fixtures::{
    deps, has_been_up, mail_to, run_job, run_job_failing, run_waiting_jobs, server_email, Mailbox,
    TestResult,
};
use super::no_probe_can_check;
use super::probe_major_release::{owned_by, person, probe, team};

const JOB: &str = "Probe:UpdateConnectionStatus";
/// The job that tells people what [`JOB`] found.
const NOTICE: &str = "Probe:TellOwnersItConnectedOrDisconnected";
/// The job that tells people which of their monitors [`JOB`] found without a probe.
const WITHOUT_PROBE: &str = "Monitor:TellOwnersOfMonitorsWithoutProbe";
const NO_PROBE_IS_ON: &str = "Send monitor notification when no probes are monitoring the monitor";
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

    /// A website created `minutes_ago`, whose feed says so where `is_said`.
    async fn monitor_of_long_ago(
        &self,
        name: &str,
        (minutes_ago, is_said): (i32, bool),
        probes: &[(Uuid, bool)],
    ) -> Result<Uuid, sqlx::Error> {
        let monitor = self.monitor(name, probes).await?;
        sqlx::query(
            r#"WITH created AS (
                   UPDATE "Monitor" SET "createdAt" = NOW() - make_interval(mins => $2)
                   WHERE _id = $1
                   RETURNING _id, "projectId", "createdAt"
               )
               INSERT INTO "MonitorFeed"
                 (version, "projectId", "monitorId", "feedInfoInMarkdown",
                  "monitorFeedEventType", "displayColor", "postedAt", "createdAt")
               SELECT 1, "projectId", _id, 'Monitor Created', 'MonitorCreated', '#00ff00',
                      "createdAt", "createdAt"
               FROM created WHERE $3"#,
        )
        .bind(monitor)
        .bind(minutes_ago)
        .bind(is_said)
        .execute(&self.pool)
        .await?;
        Ok(monitor)
    }

    /// Switches a column of `monitor` on.
    async fn is_set(&self, monitor: Uuid, column: &str) -> Result<(), sqlx::Error> {
        let sql = format!(r#"UPDATE "Monitor" SET "{column}" = TRUE WHERE _id = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(monitor)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The monitors that say that no probe is switched on for them, by name.
    async fn without_probe(&self) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT name FROM "Monitor" WHERE "isNoProbeEnabledOnThisMonitor" ORDER BY name"#,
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

    /// The subjects of [`Self::emails_to`].
    fn subjects_to(&self, email: &str) -> Vec<String> {
        let emails = self.emails_to(email).into_iter();
        emails.map(|(subject, _)| subject).collect()
    }

    /// Ada owns the probe `alpha`, and Ben the monitor that it alone checks: the probe.
    async fn alpha_of_ada_and_ben(&self) -> Result<Uuid, sqlx::Error> {
        let (pool, project) = (&self.pool, self.project);
        let ada = person(pool, project, self.members, "ada@example.com").await?;
        let ben = person(pool, project, self.members, "ben@example.com").await?;
        self.is_told_of(ada, PROBE_STATUS).await?;
        self.is_told_of(ben, MONITORS_OF_A_PROBE).await?;
        let alpha = probe(pool, project, "alpha", None).await?;
        owned_by(pool, project, alpha, ada).await?;
        let shop = self.monitor("shop", &[(alpha, true)]).await?;
        self.is_owned_by(shop, ben).await?;
        Ok(alpha)
    }

    /// A run that finds the probe behind, and all that it tells people of it.
    async fn finds_behind(&self, probe: &DevicePollsBehind) {
        tell_owners_of_waiting_devices(&self.deps, &TooSlow, std::slice::from_ref(probe)).await;
        notices_on_their_way::finish().await;
    }

    /// The job looks at the probes, and tells people of those it finds changed.
    async fn looks_and_tells(&self) -> TestResult {
        run_job(&self.deps, JOB, JobDeadline::none()).await?;
        let (_, failed) = run_waiting_jobs(&self.deps, NOTICE).await?;
        assert!(failed.is_empty(), "{failed:?}");
        Ok(())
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

/// Monitors that need a probe and have none never said so. Ada owns three of them and Ben the
/// project, in which one has no owner. Each gets one message, also where the mail server is away at
/// first. One that says so already, one that a probe checks, one that needs none or is switched off,
/// one just created, and one whose create is still to be finished, which gives it its probes: of
/// these nobody hears.
#[tokio::test]
async fn people_are_told_once_of_their_monitors_without_a_probe() -> TestResult {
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
        lab.is_told_of(user, NO_PROBE_IS_ON).await?;
    }
    let alpha = probe(&lab.pool, lab.project, "alpha", None).await?;
    let mut of_ada = Vec::new();
    // The shop is older than every entry of a feed.
    for (name, created, probes) in [
        ("Shop", (300, false), &[][..]),
        ("API", (120, true), &[]),
        ("Checkout", (120, true), &[(alpha, false)]),
    ] {
        let monitor = lab.monitor_of_long_ago(name, created, probes).await?;
        lab.is_owned_by(monitor, ada).await?;
        of_ada.push((name, monitor));
    }
    let said = (120, true);
    lab.monitor_of_long_ago("Nightly jobs", said, &[]).await?;
    let says_so = lab.monitor_of_long_ago("Old shop", said, &[]).await?;
    let checked = [(alpha, true)];
    let checked = lab.monitor_of_long_ago("Payments", said, &checked).await?;
    let paused = lab.monitor_of_long_ago("Paused", said, &[]).await?;
    for (monitor, column) in [
        (says_so, "isNoProbeEnabledOnThisMonitor"),
        (checked, "isNoProbeEnabledOnThisMonitor"),
        (paused, "disableActiveMonitoring"),
    ] {
        lab.is_set(monitor, column).await?;
    }
    let needs_none = lab.monitor_of_long_ago("Backups", said, &[]).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "monitorType" = 'Incoming Request' WHERE _id = $1"#)
        .bind(needs_none)
        .execute(&lab.pool)
        .await?;
    lab.monitor_of_long_ago("Just created", (5, true), &[])
        .await?;
    lab.monitor_of_long_ago("Half made", (120, false), &[])
        .await?;

    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    let marked = ["API", "Checkout", "Nightly jobs", "Old shop", "Shop"];
    assert_eq!(lab.without_probe().await?, marked);
    let tries = || run_waiting_jobs(&lab.deps, WITHOUT_PROBE);
    lab.mailbox.is_away.store(true, Ordering::Relaxed);
    let (told, failed) = tries().await?;
    assert_eq!((told, failed.len()), (0, 1), "{failed:?}");
    lab.mailbox.is_away.store(false, Ordering::Relaxed);
    assert_eq!(tries().await?, (1, Vec::new()));

    let to_ada = lab.emails_to("ada@example.com");
    let [(subject, text)] = to_ada.as_slice() else {
        return Err(format!("{to_ada:?}").into());
    };
    assert_eq!(
        subject,
        "[No Probe Enabled] 3 monitors are not being monitored"
    );
    let monitors = format!("https://app.example.com/dashboard/{}/monitors", lab.project);
    let mut parts = vec![
        format!("{monitors}/probe-disabled?filters=none"),
        "because you are an owner of these monitors".to_string(),
    ];
    for (name, monitor) in of_ada {
        parts.extend([name.to_string(), format!("{monitors}/{monitor}")]);
    }
    for part in parts {
        assert!(text.contains(&part), "{part} is not in {text}");
    }
    let to_ben = lab.emails_to("ben@example.com");
    let [(subject, text)] = to_ben.as_slice() else {
        return Err(format!("{to_ben:?}").into());
    };
    assert_eq!(
        subject,
        "[No Probe Enabled] Nightly jobs is not being monitored"
    );
    let why = "because no owners have been added to this monitor";
    assert!(text.contains(why), "{why} is not in {text}");

    lab.cache.delete("monitor-probe-flags-compared").await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    assert_eq!(tries().await?, (0, Vec::new()));
    assert_eq!(lab.without_probe().await?, marked);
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
    lab.looks_and_tells().await?;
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
        format!("{monitors}/probe-disconnected?filters&#x3D;none&amp;"),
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
    lab.looks_and_tells().await?;
    assert!(lab.mailbox.sent.lock().is_empty());

    lab.answers(alpha).await?;
    lab.looks_and_tells().await?;
    assert_eq!(
        lab.subjects_to("ada@example.com"),
        ["[Probe Connected] alpha: 2 monitors being monitored again"]
    );
    assert_eq!(
        lab.subjects_to("ben@example.com"),
        ["[Probe Connected] alpha: 1 monitor being monitored again"]
    );
    Ok(())
}

/// Monitors that are archived, turned off or paused by an incident or maintenance event are in
/// neither the disconnected nor the reconnected probe notice, and an owner whose monitors are all
/// such receives neither notice (#20900).
#[tokio::test]
async fn monitors_that_are_archived_disabled_or_paused_are_left_out_of_probe_notices() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lab = Lab::new(pool).await?;
    let ada = person(&lab.pool, lab.project, lab.members, "ada@example.com").await?;
    let ben = person(&lab.pool, lab.project, lab.members, "ben@example.com").await?;
    for user in [ada, ben] {
        lab.is_told_of(user, MONITORS_OF_A_PROBE).await?;
    }
    let office = probe(&lab.pool, lab.project, "Office", None).await?;
    let active = lab.monitor("Checkout API", &[(office, true)]).await?;
    let archived = lab.monitor("Old API", &[(office, true)]).await?;
    let disabled = lab.monitor("Turned Off", &[(office, true)]).await?;
    let incident_paused = lab.monitor("Incident Paused", &[(office, true)]).await?;
    let maint_paused = lab.monitor("Maint Paused", &[(office, true)]).await?;
    let bens_disabled = lab.monitor("Ben Off", &[(office, true)]).await?;
    for monitor in [active, archived, disabled, incident_paused, maint_paused] {
        lab.is_owned_by(monitor, ada).await?;
    }
    lab.is_owned_by(bens_disabled, ben).await?;

    for (monitor, column) in [
        (archived, "isArchived"),
        (disabled, "disableActiveMonitoring"),
        (
            incident_paused,
            "disableActiveMonitoringBecauseOfManualIncident",
        ),
        (
            maint_paused,
            "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
        ),
        (bens_disabled, "disableActiveMonitoring"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "Monitor" SET "{column}" = TRUE WHERE "_id" = $1"#
        )))
        .bind(monitor)
        .execute(&lab.pool)
        .await?;
    }

    lab.goes_silent(office).await?;
    lab.looks_and_tells().await?;
    let to_ada = lab.emails_to("ada@example.com");
    assert_eq!(to_ada.len(), 1, "{to_ada:?}");
    let (subject, body) = &to_ada[0];
    assert_eq!(
        subject,
        "[Probe Disconnected] Office: 1 monitor not being monitored"
    );
    assert!(body.contains("Checkout API"), "{body}");
    for hidden in ["Old API", "Turned Off", "Incident Paused", "Maint Paused"] {
        assert!(!body.contains(hidden), "{hidden} in {body}");
    }
    assert!(
        lab.emails_to("ben@example.com").is_empty(),
        "owner of only disabled monitors should get no disconnected notice"
    );

    lab.answers(office).await?;
    lab.looks_and_tells().await?;
    let to_ada = lab.emails_to("ada@example.com");
    assert_eq!(to_ada.len(), 1, "{to_ada:?}");
    let (subject, body) = &to_ada[0];
    assert_eq!(
        subject,
        "[Probe Connected] Office: 1 monitor being monitored again"
    );
    assert!(body.contains("Checkout API"), "{body}");
    for hidden in ["Old API", "Turned Off", "Incident Paused", "Maint Paused"] {
        assert!(!body.contains(hidden), "{hidden} in {body}");
    }
    assert!(
        lab.emails_to("ben@example.com").is_empty(),
        "owner of only disabled monitors should get no reconnected notice"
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
    lab.looks_and_tells().await?;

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

/// The owners of the probe cannot be read, and later the mail server is away: whoever could not
/// be told is told by the next try, and nobody twice.
#[tokio::test]
async fn whoever_could_not_be_told_is_told_by_the_next_try() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lab = Lab::new(pool).await?;
    let alpha = lab.alpha_of_ada_and_ben().await?;
    let tries = || run_waiting_jobs(&lab.deps, NOTICE);
    let rename = |from: &str, to: &str| {
        sqlx::AssertSqlSafe(format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#))
    };

    lab.goes_silent(alpha).await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    sqlx::query(rename("ProbeOwnerUser", "NotReadable"))
        .execute(&lab.pool)
        .await?;
    let (told, failed) = tries().await?;
    assert_eq!((told, failed.len()), (0, 1), "{failed:?}");
    assert_eq!(
        lab.subjects_to("ben@example.com"),
        ["[Probe Disconnected] alpha: 1 monitor not being monitored"]
    );
    sqlx::query(rename("NotReadable", "ProbeOwnerUser"))
        .execute(&lab.pool)
        .await?;
    assert_eq!(tries().await?, (1, Vec::new()));
    assert_eq!(
        lab.subjects_to("ada@example.com"),
        ["[Probe Disconnected] alpha"]
    );
    assert!(lab.mailbox.sent.lock().is_empty(), "Ben was told already");

    lab.answers(alpha).await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    lab.mailbox.is_away.store(true, Ordering::Relaxed);
    let (told, failed) = tries().await?;
    assert_eq!((told, failed.len()), (0, 1), "{failed:?}");
    lab.mailbox.is_away.store(false, Ordering::Relaxed);
    assert_eq!(tries().await?, (1, Vec::new()));
    assert_eq!(
        lab.subjects_to("ada@example.com"),
        ["[Probe Connected] alpha"]
    );
    assert_eq!(
        lab.subjects_to("ben@example.com"),
        ["[Probe Connected] alpha: 1 monitor being monitored again"]
    );
    assert_eq!(tries().await?, (0, Vec::new()));
    Ok(())
}

/// The probe answers again before anybody heard that it did not: nobody is told any more that it
/// is disconnected.
#[tokio::test]
async fn a_probe_that_is_back_before_anybody_heard_is_not_called_disconnected() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lab = Lab::new(pool).await?;
    let alpha = lab.alpha_of_ada_and_ben().await?;

    lab.goes_silent(alpha).await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    let gone: Value =
        sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1"#)
            .bind(NOTICE)
            .fetch_one(&lab.pool)
            .await?;
    assert_eq!(
        gone["backoffDelayInMs"], 60_000,
        "tried again a minute later"
    );

    lab.answers(alpha).await?;
    run_job(&lab.deps, JOB, JobDeadline::none()).await?;
    assert_eq!(
        run_waiting_jobs(&lab.deps, NOTICE).await?,
        (1, Vec::new()),
        "the older notice waits no more"
    );
    assert_eq!(
        lab.subjects_to("ada@example.com"),
        ["[Probe Connected] alpha"]
    );
    assert_eq!(
        lab.subjects_to("ben@example.com"),
        ["[Probe Connected] alpha: 1 monitor being monitored again"]
    );

    // A worker that had begun with it finds that it is not so any more.
    let begun = EnqueueJob::new("Worker", gone);
    assert_eq!(no_probe_can_check::run(&lab.deps, begun).await?, 0);
    assert!(lab.mailbox.sent.lock().is_empty());
    Ok(())
}

/// What the database does not take of one probe is left for the next run, all of it: the probe's
/// status, its monitors' marks and the notice. The other probe's is written and told.
#[tokio::test]
async fn a_probe_that_cannot_be_written_holds_up_no_other() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lab = Lab::new(pool).await?;
    let alpha = lab.alpha_of_ada_and_ben().await?;
    let cem = person(&lab.pool, lab.project, lab.members, "cem@example.com").await?;
    lab.is_told_of(cem, PROBE_STATUS).await?;
    let beta = probe(&lab.pool, lab.project, "beta", None).await?;
    owned_by(&lab.pool, lab.project, beta, cem).await?;
    lab.monitor("blog", &[(beta, true)]).await?;
    for statement in [
        format!(
            r#"CREATE FUNCTION fail_notice() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                   IF NEW."payload" -> 'data' ->> 'probeId' = '{alpha}' THEN
                       RAISE EXCEPTION 'the test fails this notice';
                   END IF;
                   RETURN NEW;
               END $$"#
        ),
        r#"CREATE TRIGGER fail_notice BEFORE INSERT ON "ou_jobs"
           FOR EACH ROW EXECUTE FUNCTION fail_notice()"#
            .to_string(),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&lab.pool)
            .await?;
    }

    lab.goes_silent(alpha).await?;
    lab.goes_silent(beta).await?;
    let failure = run_job_failing(&lab.deps, JOB).await?.to_string();
    assert!(failure.contains(&alpha.to_string()), "{failure}");
    assert_eq!(lab.not_monitored().await?, ["blog"]);
    let status: String =
        sqlx::query_scalar(r#"SELECT "connectionStatus" FROM "Probe" WHERE _id = $1"#)
            .bind(alpha)
            .fetch_one(&lab.pool)
            .await?;
    assert_eq!(status, "connected");
    assert_eq!(run_waiting_jobs(&lab.deps, NOTICE).await?, (1, Vec::new()));
    assert_eq!(
        lab.subjects_to("cem@example.com"),
        ["[Probe Disconnected] beta"]
    );
    assert!(lab.mailbox.sent.lock().is_empty());

    sqlx::query(r#"DROP TRIGGER fail_notice ON "ou_jobs""#)
        .execute(&lab.pool)
        .await?;
    lab.looks_and_tells().await?;
    assert_eq!(lab.not_monitored().await?, ["blog", "shop"]);
    assert_eq!(
        lab.subjects_to("ada@example.com"),
        ["[Probe Disconnected] alpha"]
    );
    assert_eq!(
        lab.subjects_to("ben@example.com"),
        ["[Probe Disconnected] alpha: 1 monitor not being monitored"]
    );
    assert!(lab.mailbox.sent.lock().is_empty());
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
        lab.finds_behind(&behind(since)).await;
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
    lab.finds_behind(&behind(1)).await;
    assert!(lab.emails_to("ada@example.com").is_empty());
    Ok(())
}

/// The mail server is away when a probe falls behind, and then what is noted of Cem cannot be
/// written: whoever was not told is told by the next run that finds the probe behind, and nobody
/// twice.
#[tokio::test]
async fn whoever_did_not_hear_that_a_probe_is_behind_is_told_by_the_next_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lab = Lab::new(pool).await?;
    let ada = person(&lab.pool, lab.project, lab.members, "ada@example.com").await?;
    let cem = person(&lab.pool, lab.project, lab.members, "cem@example.com").await?;
    let alpha = probe(&lab.pool, lab.project, "alpha", None).await?;
    for user in [ada, cem] {
        lab.is_told_of(user, PROBE_STATUS).await?;
        owned_by(&lab.pool, lab.project, alpha, user).await?;
    }
    let behind = DevicePollsBehind {
        probe_id: alpha,
        since: Utc::now() - Duration::minutes(90),
        behind_by: None,
        waiting_devices: 3,
    };
    let told_by_a_run = || async {
        lab.finds_behind(&behind).await;
        ["ada@example.com", "cem@example.com"].map(|email| lab.subjects_to(email).len())
    };

    lab.mailbox.is_away.store(true, Ordering::Relaxed);
    assert_eq!(told_by_a_run().await, [0, 0]);
    lab.mailbox.is_away.store(false, Ordering::Relaxed);

    for statement in [
        format!(
            r#"CREATE FUNCTION fail_note() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                   IF NEW."userId" = '{cem}' THEN
                       RAISE EXCEPTION 'the test fails this note';
                   END IF;
                   RETURN NEW;
               END $$"#
        ),
        r#"CREATE TRIGGER fail_note BEFORE INSERT OR UPDATE ON "OwnerNotificationDelivery"
           FOR EACH ROW EXECUTE FUNCTION fail_note()"#
            .to_string(),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&lab.pool)
            .await?;
    }
    assert_eq!(told_by_a_run().await, [1, 0]);
    sqlx::query(r#"DROP TRIGGER fail_note ON "OwnerNotificationDelivery""#)
        .execute(&lab.pool)
        .await?;

    assert_eq!(told_by_a_run().await, [0, 1]);
    assert_eq!(told_by_a_run().await, [0, 0]);
    Ok(())
}
