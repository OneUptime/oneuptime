//! `InstanceUpdate:CheckForNewVersion` against a stand-in for GitHub: what it
//! writes on `GlobalConfig`, what it asks and when it does not ask again, and
//! the email the owners get once per advisory that affects the version.

use crate::fixtures::{run_job, TestResult};
use async_trait::async_trait;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_admin::update_available::UpdateSource as _;
use ou_cache::LocalCacheBackend;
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
use ou_workers::update_check::job::read_stored_update_check;
use ou_workers::update_check::HealthUpdates;
use ou_workers::update_check::{
    build_update_status, ReleaseChannel, UpdateStatusInput, UPDATE_CHECK_JOB_NAME,
};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

const RUNNING: &str = "18.7.0";
const AFFECTING: &str = "GHSA-aaaa-bbbb-cccc";
const NOT_AFFECTING: &str = "GHSA-dddd-eeee-ffff";

/// What the stand-in answers, and what it was asked.
#[derive(Debug)]
struct GitHub {
    latest: Mutex<(u16, Value)>,
    releases: Mutex<Vec<Value>>,
    advisories: Mutex<(u16, Value)>,
    asked: Mutex<Vec<String>>,
}

impl GitHub {
    fn asked(&self) -> Vec<String> {
        self.asked.lock().clone()
    }
}

fn release(version: &str, published_at: &str, body: &str) -> Value {
    json!({
        "tag_name": version,
        "published_at": published_at,
        "draft": false,
        "prerelease": false,
        "body": body,
    })
}

fn advisory(ghsa_id: &str, severity: &str, vulnerable: &str, patched: &str) -> Value {
    json!({
        "ghsa_id": ghsa_id,
        "cve_id": null,
        "summary": format!("Summary of {ghsa_id}"),
        "severity": severity,
        "html_url": format!("https://github.com/OneUptime/oneuptime/security/advisories/{ghsa_id}"),
        "published_at": "2026-12-10T00:00:00Z",
        "state": "published",
        "withdrawn_at": null,
        "vulnerabilities": [
            {"vulnerable_version_range": vulnerable, "patched_versions": patched}
        ],
    })
}

/// 18.9.0 is out, with a breaking change; one advisory affects 18.7.0 and
/// 18.8.0 fixes it, another affects only versions before 18.0.0.
fn github() -> Arc<GitHub> {
    Arc::new(GitHub {
        latest: Mutex::new((
            200,
            release("v18.9.0", "2026-12-01T10:00:00Z", "## Fixes\n- a fix"),
        )),
        releases: Mutex::new(vec![
            release(
                "18.9.0",
                "2026-12-01T10:00:00Z",
                "## ⚠️ Breaking changes\n\n- **Helm:** Rename the probe values (#14000)\n\n## Fixes\n- a fix\n",
            ),
            release("18.8.0", "2026-11-20T10:00:00Z", "## Fixes\n- a fix"),
            release("18.7.0", "2026-11-10T10:00:00Z", "## Fixes\n- a fix"),
        ]),
        advisories: Mutex::new((
            200,
            json!([
                advisory(AFFECTING, "high", "< 18.8.0", "18.8.0"),
                advisory(NOT_AFFECTING, "low", "< 18.0.0", "18.0.0"),
            ]),
        )),
        asked: Mutex::new(Vec::new()),
    })
}

fn answer(status: u16, body: Value) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = (status, Json(body)).into_response();
    if status == StatusCode::FORBIDDEN {
        response
            .headers_mut()
            .insert("x-ratelimit-remaining", HeaderValue::from_static("0"));
    }
    response
}

async fn latest(State(github): State<Arc<GitHub>>, uri: Uri, headers: HeaderMap) -> Response {
    note(&github, &uri, &headers);
    let (status, body) = github.latest.lock().clone();
    answer(status, body)
}

async fn releases(
    State(github): State<Arc<GitHub>>,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    note(&github, &uri, &headers);
    let page = query
        .get("page")
        .and_then(|page| page.parse::<usize>().ok())
        .unwrap_or(1);
    let items = if page == 1 {
        github.releases.lock().clone()
    } else {
        Vec::new()
    };
    answer(200, Value::Array(items))
}

async fn advisories(State(github): State<Arc<GitHub>>, uri: Uri, headers: HeaderMap) -> Response {
    note(&github, &uri, &headers);
    let (status, body) = github.advisories.lock().clone();
    answer(status, body)
}

fn note(github: &GitHub, uri: &Uri, headers: &HeaderMap) {
    // GitHub is told who asks, and nothing about the installation.
    assert_eq!(
        headers
            .get("user-agent")
            .and_then(|value| value.to_str().ok()),
        Some("OneUptime")
    );
    assert_eq!(
        headers
            .get("x-github-api-version")
            .and_then(|value| value.to_str().ok()),
        Some("2022-11-28")
    );
    github.asked.lock().push(uri.to_string());
}

/// The stand-in's base address.
async fn serve(github: Arc<GitHub>) -> Result<String, std::io::Error> {
    let app = Router::new()
        .route("/repos/o/r/releases/latest", get(latest))
        .route("/repos/o/r/releases", get(releases))
        .route("/repos/o/r/security-advisories", get(advisories))
        .with_state(github);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{address}/repos/o/r"))
}

/// A mail server that keeps what it is handed, or refuses it.
#[derive(Debug, Default)]
struct Mailbox {
    refuse: AtomicBool,
    sent: Mutex<Vec<EmailMessage>>,
}

#[async_trait]
impl MailTransport for Mailbox {
    fn provider_name(&self) -> &'static str {
        "UpdateCheckTestMailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(EmailError::Transport("the mail server is down".to_owned()));
        }
        self.sent.lock().push(message.clone());
        Ok(None)
    }
}

#[derive(Debug)]
struct Transports(Arc<Mailbox>);

#[async_trait]
impl MailTransport for Transports {
    fn provider_name(&self) -> &'static str {
        "UpdateCheckTestMailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.send_mail(message).await
    }
}

#[async_trait]
impl MailTransports for Transports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Transports(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Transports(Arc::clone(&self.0)))
    }
}

/// The deps of a server running 18.7.0 at `app.example.com`, asking the
/// stand-in at `base`, with `extra` settings.
fn deps_for(
    pool: &PgPool,
    mailbox: &Arc<Mailbox>,
    base: &str,
    extra: &[(&str, &str)],
) -> ExecutorDeps {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(Transports(Arc::clone(mailbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://app.example.com/admin".to_owned(),
    ));
    let mut env = vec![
        ("APP_VERSION".to_string(), RUNNING.to_string()),
        ("HOST".to_string(), "app.example.com".to_string()),
        ("HTTP_PROTOCOL".to_string(), "https".to_string()),
        (
            "LATEST_RELEASE_CHECK_URL".to_string(),
            format!("{base}/releases/latest"),
        ),
        (
            "SECURITY_ADVISORIES_CHECK_URL".to_string(),
            format!("{base}/security-advisories"),
        ),
    ];
    env.extend(
        extra
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string())),
    );
    ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(Arc::new(EnvSource::from_pairs(env)))
    .with_mail_service(mail)
}

/// `GlobalConfig`'s row, with a mail server and an admin notification
/// email; a master admin, and one who is disabled.
async fn installation(pool: &PgPool) -> TestResult {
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
           SET "emailServerType" = 'Custom SMTP',
               "smtpHost" = 'smtp.test.local',
               "smtpPort" = 587,
               "smtpFromEmail" = 'alerts@oneuptime.com',
               "smtpFromName" = 'OneUptime',
               "adminNotificationEmail" = ' Ops@Example.com '
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    for (email, is_disabled) in [("admin@example.com", false), ("gone@example.com", true)] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified",
                                   "isMasterAdmin", "isDisabled", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Admin', $3, TRUE, TRUE, $4, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(email)
        .bind(format!("usr-{}", id.simple()))
        .bind(is_disabled)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Moves every time the check stored back by `by`, as if it ran then.
async fn age(pool: &PgPool, by: ChronoDuration) -> TestResult {
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "latestReleaseCheckedAt" = "latestReleaseCheckedAt" - $2::interval,
               "securityAdvisoriesCheckedAt" = "securityAdvisoriesCheckedAt" - $2::interval,
               "updateCheckLastAttemptAt" = "updateCheckLastAttemptAt" - $2::interval
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .bind(format!("{} seconds", by.num_seconds()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn check(deps: &ExecutorDeps) -> TestResult {
    run_job(deps, UPDATE_CHECK_JOB_NAME, JobDeadline::none()).await?;
    Ok(())
}

fn is_recent(at: Option<DateTime<Utc>>) -> bool {
    at.is_some_and(|at| (Utc::now() - at).num_seconds().abs() < 120)
}

/// A self-hosted server reads the latest release, the releases in between
/// with their breaking changes and the published advisories; its owners -
/// the master admin who is not disabled, and the admin notification email -
/// hear once about the advisory that affects it; nothing is asked again
/// within 12 hours, and once more after.
#[tokio::test]
async fn a_self_hosted_server_hears_of_the_new_release_and_tells_its_owners_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    installation(&pool).await?;
    let github = github();
    let base = serve(Arc::clone(&github)).await?;
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps_for(&pool, &mailbox, &base, &[]);

    check(&deps).await?;
    assert_eq!(
        github.asked(),
        vec![
            "/repos/o/r/releases/latest".to_string(),
            "/repos/o/r/releases?per_page=100&page=1".to_string(),
            "/repos/o/r/security-advisories?state=published&sort=published&direction=desc&per_page=100"
                .to_string(),
        ]
    );
    let stored = read_stored_update_check(&pool)
        .await?
        .ok_or("the row is there")?;
    assert_eq!(stored.latest_release_version.as_deref(), Some("18.9.0"));
    assert_eq!(
        stored.latest_release_published_at,
        Some("2026-12-01T10:00:00Z".parse::<DateTime<Utc>>()?)
    );
    assert!(is_recent(stored.latest_release_checked_at));
    // The release channel, with no channel stored before, stays null.
    assert_eq!(stored.latest_release_channel, None);
    assert_eq!(
        stored.newer_releases,
        Some(json!({
            "readAbove": "18.7.0",
            "newestRead": "18.9.0",
            "isComplete": true,
            "releases": [
                {
                    "version": "18.9.0",
                    "publishedAt": "2026-12-01T10:00:00.000Z",
                    "breakingChanges": ["Helm: Rename the probe values (#14000)"],
                },
                {
                    "version": "18.8.0",
                    "publishedAt": "2026-11-20T10:00:00.000Z",
                    "breakingChanges": [],
                },
            ],
        }))
    );
    let advisories = stored
        .security_advisories
        .clone()
        .ok_or("the advisories are stored")?;
    assert_eq!(
        advisories[0],
        json!({
            "ghsaId": AFFECTING,
            "cveId": null,
            "summary": format!("Summary of {AFFECTING}"),
            "severity": "high",
            "url": format!("https://github.com/OneUptime/oneuptime/security/advisories/{AFFECTING}"),
            "publishedAt": "2026-12-10T00:00:00.000Z",
            "vulnerabilities": [
                {"vulnerableVersionRange": "< 18.8.0", "patchedVersions": "18.8.0"}
            ],
        })
    );
    assert_eq!(advisories.as_array().map(Vec::len), Some(2));
    assert!(is_recent(stored.security_advisories_checked_at));
    assert!(is_recent(stored.update_check_last_attempt_at));
    assert_eq!(stored.update_check_last_failure, None);
    let emailed = stored
        .security_advisories_emailed
        .clone()
        .ok_or("the email is recorded")?;
    assert_eq!(
        emailed
            .as_object()
            .map(|record| record.keys().cloned().collect::<Vec<_>>()),
        Some(vec![AFFECTING.to_string()])
    );

    // The master admin and the admin notification email, not the disabled
    // master admin.
    let mut sent: Vec<(String, String)> = mailbox
        .sent
        .lock()
        .iter()
        .map(|message| (message.to.clone(), message.subject.clone()))
        .collect();
    sent.sort();
    let subject =
        "ACTION REQUIRED: a security advisory affects OneUptime 18.7.0 on app.example.com";
    assert_eq!(
        sent,
        vec![
            ("admin@example.com".to_string(), subject.to_string()),
            ("ops@example.com".to_string(), subject.to_string()),
        ]
    );
    let html = mailbox.sent.lock()[0].html.clone();
    assert!(html.contains("Upgrade to 18.9.0 to fix it."), "{html}");
    assert!(
        html.contains(&format!("High: Summary of {AFFECTING}")),
        "{html}"
    );
    assert!(
        html.contains("https://app.example.com/docs/installation/upgrading"),
        "{html}"
    );

    // What the Admin Dashboard is told now.
    let status = build_update_status(&UpdateStatusInput {
        current_version: RUNNING,
        is_update_check_disabled: false,
        is_self_hosted: true,
        channel: ReleaseChannel::Release,
        stored: Some(&stored),
    })
    .to_json();
    assert_eq!(status["state"], json!("security-update"));
    assert_eq!(status["latestVersion"], json!("18.9.0"));
    assert_eq!(status["recommendedVersion"], json!("18.9.0"));
    assert_eq!(status["advisories"][0]["fixedIn"], json!("18.8.0"));
    assert_eq!(status["breakingChangeCount"], json!(1));

    // And OneUptime Health, from the same record: what lies in between.
    let health = ou_admin::server_health_evaluator(pool.clone(), &deps.env, false, None, None)
        .with_update_source(Some(Arc::new(HealthUpdates::new(
            pool.clone(),
            &deps.env,
            false,
        ))))
        .evaluate_detailed()
        .await;
    let update = health
        .findings
        .iter()
        .find(|finding| finding.id == "update-available")
        .ok_or("a newer release is a finding")?;
    assert_eq!(
        update.sentence,
        "A published security advisory affects OneUptime 18.7.0, which this server runs. 18.9.0 is out, with 1 breaking change in between. Read them before you update."
    );
    assert_eq!(
        update.details,
        Some(vec![
            "18.9.0: Helm: Rename the probe values (#14000)".to_string()
        ])
    );
    // On OneUptime Cloud the update status says nothing lies in between:
    // the catalogue's words.
    let cloud = HealthUpdates::new(pool.clone(), &deps.env, true);
    assert_eq!(cloud.update().await?, None);

    // Within 12 hours of an answer nothing is asked, and nobody is emailed
    // twice.
    check(&deps).await?;
    age(&pool, ChronoDuration::hours(11)).await?;
    check(&deps).await?;
    assert_eq!(github.asked().len(), 3);
    assert_eq!(mailbox.sent.lock().len(), 2);

    // After 12 hours it asks again; the advisory was told already.
    age(&pool, ChronoDuration::hours(2)).await?;
    check(&deps).await?;
    assert_eq!(github.asked().len(), 5, "{:?}", github.asked());
    assert_eq!(mailbox.sent.lock().len(), 2);
    Ok(())
}

/// GitHub's rate limit is recorded and the last good answer kept; nothing
/// is asked within the hour after a try, and the next try that is answered
/// clears the failure.
#[tokio::test]
async fn a_failed_check_keeps_the_last_answer_and_waits_an_hour() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    installation(&pool).await?;
    let github = github();
    let base = serve(Arc::clone(&github)).await?;
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps_for(&pool, &mailbox, &base, &[]);
    check(&deps).await?;
    assert_eq!(github.asked().len(), 3);

    *github.latest.lock() = (403, json!({"message": "API rate limit exceeded"}));
    *github.advisories.lock() = (403, json!({"message": "API rate limit exceeded"}));
    age(&pool, ChronoDuration::hours(13)).await?;
    check(&deps).await?;
    let stored = read_stored_update_check(&pool)
        .await?
        .ok_or("the row is there")?;
    assert_eq!(
        stored.update_check_last_failure.as_deref(),
        Some("rate-limited")
    );
    assert_eq!(stored.latest_release_version.as_deref(), Some("18.9.0"));
    assert_eq!(
        stored
            .security_advisories
            .as_ref()
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    assert!(is_recent(stored.update_check_last_attempt_at));
    assert!(!is_recent(stored.latest_release_checked_at));
    let asked = github.asked().len();

    // Within the hour after the try nothing is asked.
    check(&deps).await?;
    assert_eq!(github.asked().len(), asked);

    *github.latest.lock() = (200, release("18.9.1", "2026-12-12T10:00:00Z", ""));
    *github.advisories.lock() = (200, json!([]));
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "updateCheckLastAttemptAt" = "updateCheckLastAttemptAt" - interval '61 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    check(&deps).await?;
    assert!(github.asked().len() > asked);
    let stored = read_stored_update_check(&pool)
        .await?
        .ok_or("the row is there")?;
    assert_eq!(stored.update_check_last_failure, None);
    assert_eq!(stored.latest_release_version.as_deref(), Some("18.9.1"));
    assert_eq!(stored.security_advisories, Some(json!([])));
    Ok(())
}

/// No owner could be emailed: nothing is recorded, and the next run - which
/// asks GitHub nothing - tries again.
#[tokio::test]
async fn an_advisory_nobody_was_told_about_is_told_on_the_next_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    installation(&pool).await?;
    let github = github();
    let base = serve(Arc::clone(&github)).await?;
    let mailbox = Arc::new(Mailbox::default());
    mailbox.refuse.store(true, Ordering::SeqCst);
    let deps = deps_for(&pool, &mailbox, &base, &[]);
    check(&deps).await?;
    let stored = read_stored_update_check(&pool)
        .await?
        .ok_or("the row is there")?;
    assert_eq!(stored.security_advisories_emailed, None);
    assert!(mailbox.sent.lock().is_empty());

    mailbox.refuse.store(false, Ordering::SeqCst);
    check(&deps).await?;
    assert_eq!(github.asked().len(), 3);
    assert_eq!(mailbox.sent.lock().len(), 2);
    let stored = read_stored_update_check(&pool)
        .await?
        .ok_or("the row is there")?;
    assert!(stored
        .security_advisories_emailed
        .as_ref()
        .and_then(|record| record.get(AFFECTING))
        .is_some());
    Ok(())
}

/// OneUptime Cloud reads the latest release alone: no advisories, no
/// releases in between, no email. `DISABLE_UPDATE_CHECK` asks nothing.
#[tokio::test]
async fn cloud_reads_the_latest_release_alone_and_a_disabled_check_asks_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    installation(&pool).await?;
    let github = github();
    let base = serve(Arc::clone(&github)).await?;
    let mailbox = Arc::new(Mailbox::default());

    let disabled = deps_for(&pool, &mailbox, &base, &[("DISABLE_UPDATE_CHECK", "TRUE")]);
    check(&disabled).await?;
    assert!(github.asked().is_empty());
    let stored = read_stored_update_check(&pool)
        .await?
        .ok_or("the row is there")?;
    assert_eq!(stored.update_check_last_attempt_at, None);

    let cloud = deps_for(&pool, &mailbox, &base, &[]).with_billing_enabled(true);
    check(&cloud).await?;
    assert_eq!(
        github.asked(),
        vec!["/repos/o/r/releases/latest".to_string()]
    );
    let stored = read_stored_update_check(&pool)
        .await?
        .ok_or("the row is there")?;
    assert_eq!(stored.latest_release_version.as_deref(), Some("18.9.0"));
    assert_eq!(stored.security_advisories, None);
    assert_eq!(stored.newer_releases, None);
    assert!(mailbox.sent.lock().is_empty());
    Ok(())
}

/// The stable channel reads the newest release labelled stable from the
/// list of releases, and keeps the channel it read it for.
#[tokio::test]
async fn the_stable_channel_reads_the_newest_release_labelled_stable() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    installation(&pool).await?;
    let github = github();
    *github.releases.lock() = vec![
        release("18.9.0", "2026-12-01T10:00:00Z", "not yet"),
        release(
            "18.8.0",
            "2026-11-20T10:00:00Z",
            "<!-- oneuptime:stable-channel -->\n## Fixes\n- a fix",
        ),
        release("18.7.0", "2026-11-10T10:00:00Z", ""),
    ];
    *github.advisories.lock() = (200, json!([]));
    let base = serve(Arc::clone(&github)).await?;
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps_for(&pool, &mailbox, &base, &[("UPDATE_CHANNEL", "stable")]);
    check(&deps).await?;
    assert_eq!(
        github.asked().first().map(String::as_str),
        Some("/repos/o/r/releases?per_page=100&page=1")
    );
    let stored = read_stored_update_check(&pool)
        .await?
        .ok_or("the row is there")?;
    assert_eq!(stored.latest_release_version.as_deref(), Some("18.8.0"));
    assert_eq!(stored.latest_release_channel.as_deref(), Some("stable"));
    let row = sqlx::query(r#"SELECT "latestReleaseChannel" FROM "GlobalConfig" WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("latestReleaseChannel")?
            .as_deref(),
        Some("stable")
    );
    Ok(())
}
