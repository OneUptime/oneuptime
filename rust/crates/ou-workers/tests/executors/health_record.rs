//! OneUptime Health's record, kept by the Workers (#14399): each check's
//! findings open, see and close periods as Node's do; master admins are
//! told what opened and what cleared, in Node's words, and what was told is
//! kept in `serverAlertState` beside what the rest of the server keeps
//! there; the weekly digest goes out only when a check ran in the week and
//! there is something to say.

use crate::fixtures::{deps, mail_to, run_job, server_email, start_job, Mailbox, TestResult};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use fred::interfaces::ClientLike;
use ou_admin::health_catalogue::{catalogue, finding};
use ou_admin::health_findings::CHECKS_MADE;
use ou_admin::health_history::{read_periods, record_check, HealthCheck};
use ou_admin::status_health::InstallationHealthLevel;
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::setup::InstallKind;
use ou_config::EnvSource;
use ou_workers::cron::HandlerError;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::finding_alerts::{self, ServerAlertSenders};
use ou_workers::executors::health_record::{self, DigestSkipped};
use ou_workers::executors::server_alert_destinations::ServerAlertDestinationSender;
use ou_workers::executors::server_alert_subjects::SubjectSignals;
use ou_workers::{ExecutorDeps, InstallationHealthSource};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

const FIX: InstallationHealthLevel = InstallationHealthLevel::Fix;
const WARN: InstallationHealthLevel = InstallationHealthLevel::Warn;

/// A check that made every check this release makes, but `unchecked`, and
/// found `found`.
fn check(
    checked_at: DateTime<Utc>,
    found: &[(&str, InstallationHealthLevel)],
    unchecked: &[&str],
) -> HealthCheck {
    HealthCheck {
        checked_at,
        findings: found
            .iter()
            .map(|(id, level)| finding(id, *level, InstallKind::DockerCompose).build())
            .collect(),
        checked: CHECKS_MADE
            .iter()
            .filter(|made| !unchecked.contains(made))
            .map(|made| (*made).to_string())
            .collect(),
        unchecked: unchecked.iter().map(|check| (*check).to_string()).collect(),
    }
}

/// Checks that find what the test says they find next.
#[derive(Debug)]
struct NextCheck(Mutex<HealthCheck>);

impl NextCheck {
    async fn set(&self, next: HealthCheck) {
        *self.0.lock().await = next;
    }
}

#[async_trait]
impl InstallationHealthSource for NextCheck {
    async fn evaluate(&self) -> HealthCheck {
        self.0.lock().await.clone()
    }
}

/// What was sent, by whom.
#[derive(Debug, Default)]
struct Sent {
    pushes: Vec<(String, String, String, String)>,
    emails: Vec<(String, String, String)>,
}

/// Senders that keep what they are given: pushes reach no device.
#[derive(Debug, Default)]
struct KeptSenders(Mutex<Sent>);

#[async_trait]
impl ServerAlertSenders for KeptSenders {
    async fn push(&self, title: &str, body: &str, click_action: &str, tag: &str) -> bool {
        self.0.lock().await.pushes.push((
            title.to_string(),
            body.to_string(),
            click_action.to_string(),
            tag.to_string(),
        ));
        false
    }

    async fn sms(&self, _to: &str, _text: &str) -> bool {
        false
    }

    async fn email(&self, to: &str, title: &str, body: &str) -> bool {
        self.0
            .lock()
            .await
            .emails
            .push((to.to_string(), title.to_string(), body.to_string()));
        true
    }
}

impl KeptSenders {
    async fn take_emails(&self) -> Vec<(String, String, String)> {
        std::mem::take(&mut self.0.lock().await.emails)
    }
}

async fn create_master_admin(pool: &PgPool, email: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, slug, "isMasterAdmin")
           VALUES (1, $1, $2, TRUE) RETURNING _id"#,
    )
    .bind(email)
    .bind(format!("admin-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// A period's `(checkCount, clearCheckCount, clearedAt, closedAt)`.
type PeriodCounts = (i32, i32, Option<DateTime<Utc>>, Option<DateTime<Utc>>);

async fn period_of(pool: &PgPool, key: &str) -> Result<PeriodCounts, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "checkCount", "clearCheckCount", "clearedAt", "closedAt"
           FROM "InstanceHealthFindingPeriod"
           WHERE "findingKey" = $1 AND "deletedAt" IS NULL
           ORDER BY "openedAt" DESC LIMIT 1"#,
    )
    .bind(key)
    .fetch_one(pool)
    .await
}

fn with_host(deps: ExecutorDeps) -> ExecutorDeps {
    deps.with_env(EnvSource::from_pairs([
        ("HOST", "status.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ]))
}

#[tokio::test]
async fn each_check_opens_sees_and_closes_the_periods_of_what_it_finds() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (base, _cache) = deps(&pool, Vec::new());
    let start = Utc::now() - Duration::minutes(30);
    let checks = Arc::new(NextCheck(Mutex::new(check(
        start,
        &[
            ("self-heartbeat-not-taken", FIX),
            ("migrations-pending", WARN),
            ("background-jobs-failing", FIX),
        ],
        &[],
    ))));
    let deps = base.with_installation_health(checks.clone());

    let ran = run_job(&deps, "InstanceHealth:RecordFindings", JobDeadline::none()).await?;
    assert_eq!(ran.records_processed, 1);
    let (stored_kind, finding): (String, Value) = sqlx::query_as(
        r#"SELECT "findingId", "lastFinding" FROM "InstanceHealthFindingPeriod"
           WHERE "findingKey" = 'self-heartbeat-not-taken'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_kind, "self-heartbeat-not-taken");
    assert_eq!(finding["id"], "self-heartbeat-not-taken");
    assert_eq!(finding["level"], "fix");
    let (fix_count, warn_count): (i32, i32) =
        sqlx::query_as(r#"SELECT "fixCount", "warnCount" FROM "InstanceHealthCheckRun""#)
            .fetch_one(&pool)
            .await?;
    assert_eq!((fix_count, warn_count), (2, 1));
    let made_by: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT DISTINCT "createdByActorType" FROM "InstanceHealthFindingPeriod"
           UNION ALL
           SELECT DISTINCT "createdByActorType" FROM "InstanceHealthCheckRun""#,
    )
    .fetch_all(&pool)
    .await?;
    let oneuptime = Some("System".to_string());
    assert_eq!(made_by, [oneuptime.clone(), oneuptime]);

    // The next check no longer finds the self-heartbeat, and could not ask
    // the queues whether jobs fail: that period is not counted towards closing.
    let cleared_at = start + Duration::minutes(5);
    checks
        .set(check(
            cleared_at,
            &[("migrations-pending", WARN)],
            &["queue-job-failures"],
        ))
        .await;
    run_job(&deps, "InstanceHealth:RecordFindings", JobDeadline::none()).await?;
    let (_, clear_checks, cleared, closed) = period_of(&pool, "self-heartbeat-not-taken").await?;
    assert_eq!(clear_checks, 1);
    assert_eq!(
        cleared.map(|at| at.timestamp()),
        Some(cleared_at.timestamp())
    );
    assert_eq!(closed, None);
    let (_, clear_checks, _, closed) = period_of(&pool, "background-jobs-failing").await?;
    assert_eq!((clear_checks, closed), (0, None));
    let (seen, clear_checks, _, _) = period_of(&pool, "migrations-pending").await?;
    assert_eq!((seen, clear_checks), (2, 0));

    // A second check that does not find it closes it, as of the first.
    checks
        .set(check(
            start + Duration::minutes(10),
            &[("migrations-pending", WARN)],
            &["queue-job-failures"],
        ))
        .await;
    run_job(&deps, "InstanceHealth:RecordFindings", JobDeadline::none()).await?;
    let (_, clear_checks, _, closed) = period_of(&pool, "self-heartbeat-not-taken").await?;
    assert_eq!(clear_checks, 2);
    assert_eq!(
        closed.map(|at| at.timestamp()),
        Some(cleared_at.timestamp())
    );
    let (_, _, _, closed) = period_of(&pool, "background-jobs-failing").await?;
    assert_eq!(closed, None);

    let runs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "InstanceHealthCheckRun""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(runs, 3);
    Ok(())
}

/// A period keeps the check that found it something to fix, when it was not before: what is worth
/// a look for two weeks and then breaks needs fixing since it broke.
#[tokio::test]
async fn a_period_keeps_since_when_it_needs_fixing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let start = DateTime::from_timestamp_millis(Utc::now().timestamp_millis()).ok_or("now")?
        - Duration::hours(1);
    let at = |minute: i64| start + Duration::minutes(minute);
    let (warned, broken) = ("migrations-pending", "self-heartbeat-not-taken");
    for (minute, level, since) in [
        (0, WARN, None),
        (5, WARN, None),
        (10, FIX, Some(10)),
        (15, FIX, Some(10)),
        // Worth a look again, and then it breaks once more.
        (20, WARN, Some(10)),
        (25, FIX, Some(25)),
        (30, FIX, Some(25)),
    ] {
        let found = [(warned, level), (broken, FIX)];
        record_check(&pool, &check(at(minute), &found, &[])).await?;
        let periods = read_periods(&pool, start, 10).await?;
        let fix_since = |key: &str| {
            let period = periods.iter().find(|period| period.finding_key == key);
            period.and_then(|period| period.fix_since)
        };
        assert_eq!(fix_since(warned), since.map(at), "minute {minute}");
        // Something to fix from its first check on.
        assert_eq!(fix_since(broken), Some(start), "minute {minute}");
    }
    // Two checks that do not find them close both, and what is kept stays.
    for minute in [35, 40] {
        record_check(&pool, &check(at(minute), &[], &[])).await?;
    }
    let mut closed: Vec<_> = read_periods(&pool, start, 10)
        .await?
        .into_iter()
        .map(|period| (period.finding_key, period.fix_since, period.closed_at))
        .collect();
    closed.sort();
    assert_eq!(
        closed,
        [
            (warned.to_string(), Some(at(25)), Some(at(35))),
            (broken.to_string(), Some(start), Some(at(35))),
        ]
    );
    Ok(())
}

/// Each check's answer is kept first, for the Admin Dashboard to serve while
/// it is young and for the banner's counts (#12786, Node's
/// `storeInstallationHealthAnswer`): the answer the page reads, without an
/// address proof, of the check the record holds. A source that keeps no
/// detail records its check alone.
#[tokio::test]
async fn each_check_keeps_its_answer_for_the_admin_dashboard() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (base, cache) = deps(&pool, Vec::new());
    let checking = with_host(base).with_installation_health(Arc::new(
        ou_admin::health_findings::PgInstallationHealthFindings::new(pool.clone()),
    ));
    let ran = run_job(
        &checking,
        "InstanceHealth:RecordFindings",
        JobDeadline::none(),
    )
    .await?;
    assert_eq!(ran.records_processed, 1);
    let kept = ou_admin::stored_answer::read_stored_answer(cache.as_ref())
        .await
        .ok_or("no answer kept")?;
    assert!(kept["checked"]
        .as_array()
        .is_some_and(|checked| checked.contains(&json!("postgres"))));
    assert_eq!(kept["addressProof"], Value::Null);
    assert!(kept["version"]["current"].is_string());
    // Nothing of the Workers' own process.
    assert!(kept.get("system").is_none());
    let checked_at: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "checkedAt" FROM "InstanceHealthCheckRun""#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        kept["checkedAt"],
        json!(checked_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    );

    let (base, cache) = deps(&pool, Vec::new());
    let without_detail =
        base.with_installation_health(Arc::new(NextCheck(Mutex::new(check(Utc::now(), &[], &[])))));
    run_job(
        &without_detail,
        "InstanceHealth:RecordFindings",
        JobDeadline::none(),
    )
    .await?;
    assert_eq!(
        ou_admin::stored_answer::read_stored_answer(cache.as_ref()).await,
        None
    );
    Ok(())
}

/// What watches OneUptime itself waits in PostgreSQL, and so does the lease
/// each of its jobs takes: they run while Valkey is away, and master admins
/// are told of it (#17707).
#[tokio::test]
async fn what_watches_oneuptime_itself_goes_on_while_valkey_is_away() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    valkey.client().quit().await?;
    assert!(valkey.get("anything").await.is_err());

    let mailbox = Arc::new(Mailbox::default());
    server_email(&pool).await?;
    create_master_admin(&pool, "admin@example.com").await?;
    let away = |at| check(at, &[("valkey", FIX)], &[]);
    let checks = Arc::new(NextCheck(Mutex::new(away(
        Utc::now() - Duration::minutes(5),
    ))));
    let (mut base, _cache) = deps(&pool, Vec::new());
    base.cache = Arc::clone(&valkey) as Arc<dyn CacheBackend>;
    let deps = with_host(base)
        .with_mail_service(mail_to(&pool, &mailbox))
        .with_valkey(valkey)
        .with_installation_health(checks.clone());

    let recorded = run_job(&deps, "InstanceHealth:RecordFindings", JobDeadline::none()).await?;
    assert_eq!(recorded.records_processed, 1);
    checks.set(away(Utc::now())).await;
    run_job(&deps, "InstanceHealth:RecordFindings", JobDeadline::none()).await?;
    let (seen, _, _, closed) = period_of(&pool, "valkey").await?;
    assert_eq!((seen, closed), (2, None));

    run_job(&deps, "ServerAlerts:TellMasterAdmins", JobDeadline::none()).await?;
    let title = finding("valkey", FIX, InstallKind::DockerCompose)
        .build()
        .title;
    let subject = format!("To fix on status.example.com: {title}");
    let sent: Vec<String> = {
        let sent = mailbox.sent.lock();
        sent.iter().map(|email| email.subject.clone()).collect()
    };
    assert!(sent.contains(&subject), "{subject}: {sent:?}");

    run_job(
        &deps,
        "InstanceHealth:WeeklyHealthDigest",
        JobDeadline::none(),
    )
    .await?;
    let capacity = run_job(
        &deps,
        "InstanceHealth:EvaluateInstanceCapacity",
        JobDeadline::none(),
    )
    .await?;
    assert!(capacity.records_processed > 0);
    // Over plain HTTP nobody has to be asked for the certificate.
    let plain = deps.with_env(EnvSource::from_pairs([("HOST", "status.example.com")]));
    let certificate = run_job(
        &plain,
        "InstanceHealth:EvaluateServedCertificate",
        JobDeadline::none(),
    )
    .await?;
    assert_eq!(certificate.records_processed, 1);
    Ok(())
}

/// Checks in whose middle another process starts the same job.
#[derive(Debug)]
struct StartedElsewhereToo {
    elsewhere: ExecutorDeps,
    recorded_elsewhere: Mutex<Option<u64>>,
}

#[async_trait]
impl InstallationHealthSource for StartedElsewhereToo {
    async fn evaluate(&self) -> HealthCheck {
        let job = "InstanceHealth:RecordFindings";
        let ran = start_job(&self.elsewhere, job, JobDeadline::none()).await;
        let recorded = ran.ok().map(|ran| ran.records_processed);
        *self.recorded_elsewhere.lock().await = recorded;
        check(Utc::now(), &[("postgres", FIX)], &[])
    }
}

/// Two processes of one installation never make the same check at once, also
/// where they share no Valkey.
#[tokio::test]
async fn two_processes_never_make_the_same_check_at_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (one, _cache) = deps(&pool, Vec::new());
    let (other, _cache) = deps(&pool, Vec::new());
    let found = check(Utc::now(), &[("postgres", FIX)], &[]);
    let other = other.with_installation_health(Arc::new(NextCheck(Mutex::new(found))));
    let checks = Arc::new(StartedElsewhereToo {
        elsewhere: other.clone(),
        recorded_elsewhere: Mutex::new(None),
    });
    let one = one.with_installation_health(checks.clone());

    let ran = run_job(&one, "InstanceHealth:RecordFindings", JobDeadline::none()).await?;
    assert_eq!(ran.records_processed, 1);
    assert_eq!(*checks.recorded_elsewhere.lock().await, Some(0));
    // And the other's turn comes once the first has ended.
    let ran = run_job(&other, "InstanceHealth:RecordFindings", JobDeadline::none()).await?;
    assert_eq!(ran.records_processed, 1);
    let checks: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "InstanceHealthCheckRun""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(checks, 2);
    Ok(())
}

/// One look of `ServerAlerts:TellMasterAdmins`, its own subjects standing
/// where the server's channels stand and nothing else read: what is told
/// here is OneUptime Health's findings alone.
async fn tell(
    deps: &ExecutorDeps,
    senders: &dyn ServerAlertSenders,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    finding_alerts::tell_master_admins_as(
        deps,
        senders,
        &ServerAlertDestinationSender::new(deps),
        Some(&SubjectSignals::of_sending),
        now,
    )
    .await
}

#[tokio::test]
async fn master_admins_are_told_what_opened_and_what_cleared() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (base, _cache) = deps(&pool, Vec::new());
    let deps = with_host(base);
    create_master_admin(&pool, "admin@example.com").await?;
    // What the server's subjects keep there stays as it is. Its email is set
    // up: each master admin's own email goes through it.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (_id, version, "serverAlertState", "emailServerType",
                                       "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
           VALUES ($1, 1, $2, 'Custom SMTP', 'smtp.test.local', 587, 'alerts@oneuptime.com', 'OneUptime')
           ON CONFLICT (_id) DO UPDATE SET "serverAlertState" = EXCLUDED."serverAlertState",
               "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
               "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName""#,
    )
    .bind(Uuid::nil())
    .bind(json!({"email": {"told": "failing", "toldAt": "2026-12-01T00:00:00.000Z"}}))
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let opened_at = now - Duration::minutes(5);
    for at in [opened_at, now] {
        record_check(&pool, &check(at, &[("self-heartbeat-not-taken", FIX)], &[])).await?;
    }
    let title = finding("self-heartbeat-not-taken", FIX, InstallKind::DockerCompose)
        .build()
        .title;

    let senders = KeptSenders::default();
    let told = tell(&deps, &senders, now).await?;
    assert_eq!(told, 1);
    // A push first, which no device took; then each master admin's email.
    let pushes = std::mem::take(&mut senders.0.lock().await.pushes);
    assert_eq!(pushes.len(), 1);
    let opened = pushes.first().map(|push| push.3.clone());
    // A finding with no page of its own opens OneUptime Health.
    assert_eq!(
        pushes.first().map(|push| push.2.as_str()),
        Some("/admin/health")
    );
    let emails = senders.take_emails().await;
    assert_eq!(emails.len(), 1);
    let (to, subject, body) = emails.first().cloned().ok_or("an email")?;
    assert_eq!(to, "admin@example.com");
    assert_eq!(subject, format!("To fix on status.example.com: {title}"));
    assert!(
        body.starts_with("On status.example.com: ")
            && body.ends_with("See OneUptime Health: https://status.example.com/admin/health"),
        "{body}"
    );

    let state: Value =
        sqlx::query_scalar(r#"SELECT "serverAlertState" FROM "GlobalConfig" WHERE _id = $1"#)
            .bind(Uuid::nil())
            .fetch_one(&pool)
            .await?;
    assert_eq!(state["email"]["told"], "failing");
    let told_of = &state["findings"]["self-heartbeat-not-taken"];
    assert_eq!(told_of["told"], "failing");
    assert!(told_of["toldAt"].is_string());

    // Told once: the next look says nothing.
    assert_eq!(tell(&deps, &senders, now + Duration::minutes(1)).await?, 0);
    assert!(senders.take_emails().await.is_empty());

    // Two checks that no longer find it close it: told on the next look,
    // with how long it lasted.
    let cleared_at = now + Duration::minutes(5);
    for at in [cleared_at, cleared_at + Duration::minutes(5)] {
        record_check(&pool, &check(at, &[], &[])).await?;
    }
    let later = cleared_at + Duration::minutes(6);
    assert_eq!(tell(&deps, &senders, later).await?, 1);
    // In a browser the all-clear takes the place of what it says is over.
    let pushes = std::mem::take(&mut senders.0.lock().await.pushes);
    assert_eq!(pushes.first().map(|push| push.3.clone()), opened);
    let emails = senders.take_emails().await;
    let (_, subject, body) = emails.first().cloned().ok_or("an all-clear")?;
    assert_eq!(
        subject,
        format!("No longer to fix on status.example.com: {title}")
    );
    assert_eq!(
        body,
        format!(
            "On status.example.com, OneUptime Health no longer finds this: {title}. It lasted 10 minutes."
        )
    );
    let state: Value =
        sqlx::query_scalar(r#"SELECT "serverAlertState" FROM "GlobalConfig" WHERE _id = $1"#)
            .bind(Uuid::nil())
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        state["findings"]["self-heartbeat-not-taken"]["told"],
        "working"
    );
    assert_eq!(state["email"]["told"], "failing");
    Ok(())
}

#[tokio::test]
async fn a_server_that_bills_tells_nothing_until_its_operator_chooses() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (base, _cache) = deps(&pool, Vec::new());
    let deps = base.with_billing_enabled(true);
    create_master_admin(&pool, "admin@example.com").await?;
    let now = Utc::now();
    for at in [now - Duration::minutes(5), now] {
        record_check(&pool, &check(at, &[("self-heartbeat-not-taken", FIX)], &[])).await?;
    }
    let senders = KeptSenders::default();
    assert_eq!(tell(&deps, &senders, now).await?, 0);
    assert!(senders.take_emails().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_weekly_digest_is_sent_only_when_a_check_found_something_this_week() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (base, _cache) = deps(&pool, Vec::new());
    let senders = KeptSenders::default();
    let now = Utc::now();

    // Off by default on a server that bills its projects.
    let cloud = base.clone().with_billing_enabled(true);
    let run = health_record::send_digest(&cloud, &senders, now).await?;
    assert_eq!(run.skipped, Some(DigestSkipped::TurnedOff));

    // No check ran: nothing to say.
    let deps = with_host(base);
    let run = health_record::send_digest(&deps, &senders, now).await?;
    assert_eq!(run.skipped, Some(DigestSkipped::NothingToSay));

    // A check that found nothing: nothing to say either.
    record_check(&pool, &check(now - Duration::hours(2), &[], &[])).await?;
    let run = health_record::send_digest(&deps, &senders, now).await?;
    assert_eq!(run.skipped, Some(DigestSkipped::NothingToSay));

    // Something to fix: nobody to tell yet.
    for at in [now - Duration::hours(1), now - Duration::minutes(55)] {
        record_check(&pool, &check(at, &[("self-heartbeat-not-taken", FIX)], &[])).await?;
    }
    let run = health_record::send_digest(&deps, &senders, now).await?;
    assert_eq!(run.skipped, Some(DigestSkipped::NobodyToTell));

    // Every master admin and the Admin Notification Email, each address once.
    create_master_admin(&pool, "admin@example.com").await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (_id, version, "adminNotificationEmail")
           VALUES ($1, 1, 'ops@example.com')
           ON CONFLICT (_id) DO UPDATE SET "adminNotificationEmail" = EXCLUDED."adminNotificationEmail""#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    create_master_admin(&pool, "OPS@example.com").await?;
    let run = health_record::send_digest(&deps, &senders, now).await?;
    assert_eq!(run.skipped, None);
    assert_eq!(run.sent_to, 2);
    let emails = senders.take_emails().await;
    let recipients: Vec<&str> = emails.iter().map(|(to, _, _)| to.as_str()).collect();
    assert_eq!(recipients, ["admin@example.com", "ops@example.com"]);
    let (_, subject, body) = emails.first().cloned().ok_or("a digest")?;
    assert_eq!(
        subject,
        "OneUptime Health of status.example.com this week: 1 to fix"
    );
    let title = finding("self-heartbeat-not-taken", FIX, InstallKind::DockerCompose)
        .build()
        .title;
    assert!(body.contains("What needed attention:"), "{body}");
    assert!(
        body.contains(&format!("- To fix: {title} - open since ")),
        "{body}"
    );
    assert!(
        body.contains("OneUptime Health: https://status.example.com/admin/health"),
        "{body}"
    );
    // The page it is turned off on is one of the Admin Dashboard's.
    let turned_off_on = catalogue().admin_path("serverSetup.outageNotifications");
    assert!(
        !turned_off_on.is_empty()
            && body.ends_with(&format!(
                " Master admins turn it off under Outage Notifications: https://status.example.com{turned_off_on}"
            )),
        "{body}"
    );

    // Turned off by a master admin.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "isWeeklyHealthDigestOn" = FALSE"#)
        .execute(&pool)
        .await?;
    let run = health_record::send_digest(&deps, &senders, now).await?;
    assert_eq!(run.skipped, Some(DigestSkipped::TurnedOff));
    Ok(())
}

/// A change of the server's change log, as the server writes one.
async fn changed(
    pool: &PgPool,
    kind: &str,
    at: DateTime<Utc>,
    app_version: &str,
    metadata: Value,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    ou_db_pg::instance_change_events::write_instance_change_event(
        pool,
        &ou_db_pg::instance_change_events::InstanceChangeEventToWrite {
            kind: kind.to_string(),
            occurred_at: at,
            app_version: Some(app_version.to_string()),
            actor_user_id: None,
            summary: format!("{kind} on {app_version}"),
            metadata: Some(metadata),
            dedupe_key: None,
        },
    )
    .await?;
    let id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "InstanceChangeEvent" WHERE "kind" = $1 AND "occurredAt" = $2"#,
    )
    .bind(kind)
    .bind(at)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Once the new release has run for 15 minutes, the upgrade gets one
/// Upgrade entry in Instance Logs, with the releases, how long it took from
/// its migrations' start, the migrations it applied and the findings that
/// came and went - Partial, as something to fix came with it - and every
/// master admin an email of it (#12894, Node's `recordUpgradeReports`). A
/// version change already reported, or too young, gets none.
#[tokio::test]
async fn an_upgrade_that_settled_is_reported_once_in_the_log_and_to_master_admins() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(crate::fixtures::Mailbox::default());
    let (base, _cache) = deps(&pool, Vec::new());
    let deps = with_host(base).with_mail_service(crate::fixtures::mail_to(&pool, &mailbox));
    crate::fixtures::server_email(&pool).await?;
    create_master_admin(&pool, "admin@example.com").await?;
    // To the millisecond, as the change log is read back by its time.
    let now = chrono::DurationRound::duration_trunc(Utc::now(), Duration::milliseconds(1))
        .unwrap_or_else(|_| Utc::now());

    // The last check before the upgrade began found one thing to fix; the
    // checks after it found another, and no longer the first.
    record_check(
        &pool,
        &check(
            now - Duration::minutes(40),
            &[("self-heartbeat-not-taken", FIX)],
            &[],
        ),
    )
    .await?;
    for minutes in [10, 5] {
        record_check(
            &pool,
            &check(
                now - Duration::minutes(minutes),
                &[("background-jobs-failing", FIX)],
                &[],
            ),
        )
        .await?;
    }
    // Its migrations began 28 minutes ago, applied two, and 18.4.0 started 20 minutes ago.
    sqlx::query(
        r#"INSERT INTO "MigrationRun" ("version", "appVersion", "runner", "status", "startedAt", "heartbeatAt")
           VALUES (1, '18.4.0', 'app', 'succeeded', $1, $1)"#,
    )
    .bind(now - Duration::minutes(28))
    .execute(&pool)
    .await?;
    changed(
        &pool,
        "migrations-ran",
        now - Duration::minutes(25),
        "18.4.0",
        json!({ "migrations": ["AddUpgradeReports1809273000000", "AddColumn1809273010000"], "migrationCount": 2 }),
    )
    .await?;
    let version_change = changed(
        &pool,
        "version-changed",
        now - Duration::minutes(20),
        "18.4.0",
        json!({ "fromVersion": "18.3.0" }),
    )
    .await?;

    let written =
        ou_workers::executors::upgrade_reports::record_upgrade_reports(&deps, now).await?;
    assert_eq!(written, 1);
    let (status, message, metadata): (String, String, Value) = sqlx::query_as(
        r#"SELECT "status", "message", "metadata" FROM "InstanceHealthLog"
           WHERE "eventType" = 'Upgrade' AND "createdByActorType" = 'System'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "Partial");
    let title = |id: &str| finding(id, FIX, InstallKind::DockerCompose).build().title;
    assert_eq!(
        message,
        format!(
            "OneUptime upgraded from 18.3.0 to 18.4.0. It took 8 minutes, from the start of its migrations to 18.4.0 starting. It applied 2 schema migrations. New in OneUptime Health since the upgrade: {}. Cleared since the upgrade: {}.",
            title("background-jobs-failing"),
            title("self-heartbeat-not-taken"),
        )
    );
    assert_eq!(
        metadata["versionChangeId"],
        json!(version_change.to_string())
    );
    assert_eq!(metadata["fromVersion"], "18.3.0");
    assert_eq!(metadata["startedBy"], "migrations");
    assert_eq!(metadata["migrationCount"], 2);
    assert_eq!(
        metadata["findingsAppeared"][0]["key"],
        "background-jobs-failing"
    );
    let emails = mailbox.sent.lock().clone();
    assert_eq!(emails.len(), 1, "{emails:?}");
    assert_eq!(emails[0].to, "admin@example.com");
    assert_eq!(
        emails[0].subject,
        "OneUptime upgraded from 18.3.0 to 18.4.0"
    );
    assert!(
        emails[0]
            .html
            .contains("https://status.example.com/admin/health/instance-logs"),
        "{}",
        emails[0].html
    );

    // Reported once.
    assert_eq!(
        ou_workers::executors::upgrade_reports::record_upgrade_reports(&deps, now).await?,
        0
    );
    // A version change that has not run for 15 minutes yet waits.
    changed(
        &pool,
        "version-changed",
        now - Duration::minutes(10),
        "18.5.0",
        json!({ "fromVersion": "18.4.0" }),
    )
    .await?;
    assert_eq!(
        ou_workers::executors::upgrade_reports::record_upgrade_reports(&deps, now).await?,
        0
    );
    Ok(())
}
