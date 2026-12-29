//! `AuditLogExport:ExportAuditLogs` (#14512), as Node's `AuditLogExporter` ran it: each enabled
//! export is sent up to twenty batches a run, one worker at a time, only while the license covers
//! audit logs (on OneUptime Cloud, only while its project is on the Enterprise plan); an export
//! that keeps failing emails its people after thirty minutes, and again a day before the entries
//! it has not sent start to be deleted: each of them once, as long as it fails (#18836).

#[path = "support/audit_queue.rs"]
mod audit_queue;
#[path = "support/clickhouse.rs"]
mod clickhouse;
#[path = "support/owed_mail.rs"]
mod owed_mail;

use audit_queue::store_queued_entries;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fred::prelude::ClientLike;
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_config::{ClickHouseReadEndpoint, EnvSource};
use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{AuditEvent, WorkflowRunAsAudit};
use ou_ee::license::{
    InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider, TrustedLicenseKeyRing,
};
use ou_ee::pg_governance::{
    audit_export_batch, audit_export_destination, audit_export_failure_notice,
    build_audit_export_failure_email, AuditExportFailureFacts, AuditExportFailureNotice,
    AuditLogExportRunOptions, PgAuditLogRecorder, PgGovernanceStore, AUDIT_LOG_CH_TABLE,
    AUDIT_LOG_EXPORT_LOCK_NAMESPACE, AUDIT_LOG_EXPORT_PLAN_REQUIRED_MESSAGE,
};
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::{enterprise_job_catalog, EnterpriseJobContext, EnterpriseJobExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use owed_mail::OwedMail;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, UdpSocket};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Moves an export's cursor, as another worker or a restart from another date does.
const MOVE_CURSOR: &str = r#"UPDATE "AuditLogExport" SET "cursorCreatedAt" = now(), "cursorEntryId" = gen_random_uuid() WHERE _id = $1"#;

/// Switches an export off.
const SWITCH_OFF: &str = r#"UPDATE "AuditLogExport" SET "isEnabled" = false WHERE _id = $1"#;

/// Deletes an export, as the Dashboard does.
const DELETE: &str = r#"UPDATE "AuditLogExport" SET "deletedAt" = now() WHERE _id = $1"#;

/// A statement to run on an export, and the database to run it in.
type OnBatch = Option<(PgPool, &'static str, Uuid)>;

/// A webhook receiver: keeps the entry count of each batch it is sent, answers `status` after
/// `delay`, and on the first batch after `on_batch` is set runs its statement on its export.
#[derive(Clone)]
struct Receiver {
    batches: Arc<Mutex<Vec<usize>>>,
    status: Arc<Mutex<u16>>,
    delay: Arc<Mutex<Duration>>,
    on_batch: Arc<Mutex<OnBatch>>,
}

impl Receiver {
    fn answering(status: u16) -> Self {
        Self {
            batches: Arc::default(),
            status: Arc::new(Mutex::new(status)),
            delay: Arc::default(),
            on_batch: Arc::default(),
        }
    }

    fn batches(&self) -> Vec<usize> {
        self.batches.lock().clone()
    }
}

async fn receive(State(receiver): State<Receiver>, headers: HeaderMap) -> StatusCode {
    let entries = headers
        .get("x-oneuptime-entry-count")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let delay = *receiver.delay.lock();
    tokio::time::sleep(delay).await;
    let hook = receiver.on_batch.lock().take();
    if let Some((pool, statement, export_id)) = hook {
        let _ = sqlx::query(statement).bind(export_id).execute(&pool).await;
    }
    receiver.batches.lock().push(entries);
    StatusCode::from_u16(*receiver.status.lock()).unwrap_or(StatusCode::OK)
}

async fn serve(receiver: Receiver) -> Result<String, std::io::Error> {
    let app = Router::new()
        .route("/audit", post(receive))
        .with_state(receiver);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{address}/audit"))
}

/// `count` entries of `project_id`, recorded at `at`, kept until `kept_until`.
async fn record_entries(
    ch: &ClickHouseClient,
    project_id: Uuid,
    count: usize,
    at: DateTime<Utc>,
    kept_until: DateTime<Utc>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut lines = String::new();
    for _ in 0..count {
        lines.push_str(
            &json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "resourceType": "Monitor",
                "resourceId": Uuid::new_v4().to_string(),
                "action": "Create",
                "userType": "User",
                "changes": "[]",
                "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
                "retentionDate": kept_until.format("%Y-%m-%d %H:%M:%S").to_string(),
            })
            .to_string(),
        );
        lines.push('\n');
    }
    ch.insert_json_each_row_bytes(AUDIT_LOG_CH_TABLE, lines.as_bytes())
        .await?;
    Ok(())
}

async fn insert_project(pool: &PgPool, plan: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName", "enableAuditLogs", "auditLogsRetentionInDays")
           VALUES ($1, 1, 'Audited', $2, $3, true, 30)"#,
    )
    .bind(id)
    .bind(format!("p-{}", id.simple()))
    .bind(plan)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A Project Owner of `project_id`, on a team of their own.
async fn insert_owner(pool: &PgPool, project_id: Uuid, email: &str) -> Result<(), sqlx::Error> {
    let user = Uuid::new_v4();
    let team = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, $2, $3)"#)
        .bind(user)
        .bind(email)
        .bind(format!("u-{}", user.simple()))
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Owners', $3)"#,
    )
    .bind(team)
    .bind(project_id)
    .bind(format!("t-{}", team.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission, "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team)
    .execute(pool)
    .await?;
    Ok(())
}

/// An enabled export of `project_id` (the instance's without one), named SIEM, sending
/// `destination` from `starts_at`.
async fn insert_export(
    pool: &PgPool,
    id: Uuid,
    project_id: Option<Uuid>,
    destination: (&str, Value),
    starts_at: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "AuditLogExport" (_id, version, "projectId", name, "destinationType", config, secrets, "isEnabled", "schemaVersion", "startsAt")
           VALUES ($1, 1, $2, 'SIEM', $3, $4, '{}', true, 2, $5)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(destination.0)
    .bind(destination.1)
    .bind(starts_at)
    .execute(pool)
    .await?;
    Ok(id)
}

fn webhook(url: &str) -> (&'static str, Value) {
    ("webhook", json!({ "url": url }))
}

/// Has the export failing since `since`, its last try at `last_try`.
async fn failing(
    pool: &PgPool,
    export: Uuid,
    since: DateTime<Utc>,
    last_try: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "AuditLogExport"
           SET "failingSince" = $2, "lastAttemptAt" = $3, "consecutiveFailureCount" = 3,
               "lastError" = 'refused', "nextAttemptAt" = NULL
           WHERE _id = $1"#,
    )
    .bind(export)
    .bind(since)
    .bind(last_try)
    .execute(pool)
    .await?;
    Ok(())
}

/// Lets the export be tried again now.
async fn due_now(pool: &PgPool, export: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(r#"UPDATE "AuditLogExport" SET "nextAttemptAt" = NULL WHERE _id = $1"#)
        .bind(export)
        .execute(pool)
        .await?;
    Ok(())
}

fn license(trial_started: DateTime<Utc>) -> Arc<LicenseProvider> {
    Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            enterprise_edition_first_seen_at: Some(trial_started),
            ..LicenseInputs::default()
        })),
        TrustedLicenseKeyRing::empty(),
    ))
}

fn store_of(pool: &PgPool, ch: &ClickHouseClient) -> PgGovernanceStore {
    let store = PgGovernanceStore::new(pool.clone(), ch.clone(), None);
    store.set_webhook_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    store
}

fn executor(
    pool: &PgPool,
    ch: &ClickHouseClient,
    env: EnvSource,
    license: Arc<LicenseProvider>,
) -> EnterpriseJobExecutor {
    let ctx = EnterpriseJobContext::new(
        pool.clone(),
        None,
        env,
        Arc::clone(&license),
        Arc::new(SessionLengthProvider::new(Arc::new(
            PgSessionLengthStore::new(pool.clone()),
        ))),
        Arc::new(PgAuditLogRecorder::new(
            pool.clone(),
            ch.clone(),
            license,
            false,
        )),
        Arc::new(store_of(pool, ch)),
        None,
    );
    EnterpriseJobExecutor::new(Arc::new(ctx))
}

/// Runs the job; also whether its run was reported failed.
async fn run_job(
    executor: &EnterpriseJobExecutor,
) -> Result<(JobExecutionResult, bool), Box<dyn std::error::Error>> {
    let spec = enterprise_job_catalog()
        .iter()
        .find(|spec| spec.name == "AuditLogExport:ExportAuditLogs")
        .ok_or("no job")?;
    let ctx = WorkerJobContext::new(spec.name, spec.queue, json!({}), JobDeadline::none());
    let done = executor.execute(spec, &ctx).await?;
    Ok((done, ctx.report.has_failed()))
}

/// `(exportedEntryCount, lastError, consecutiveFailureCount)`.
async fn state_of(pool: &PgPool, id: Uuid) -> Result<(i32, Option<String>, i32), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "exportedEntryCount", "lastError", "consecutiveFailureCount" FROM "AuditLogExport" WHERE _id = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn an_export_is_sent_up_to_twenty_batches_a_run_and_the_rest_the_next() -> TestResult {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let project = insert_project(&pool, "Enterprise").await?;
    let ten_minutes_ago = now - ChronoDuration::minutes(10);
    record_entries(
        &ch,
        project,
        10_250,
        ten_minutes_ago,
        now + ChronoDuration::days(30),
    )
    .await?;
    let receiver = Receiver::answering(200);
    let url = serve(receiver.clone()).await?;
    let hour_ago = now - ChronoDuration::hours(1);
    let export = insert_export(
        &pool,
        Uuid::new_v4(),
        Some(project),
        webhook(&url),
        hour_ago,
    )
    .await?;
    let job = executor(
        &pool,
        &ch,
        EnvSource::new(),
        license(now - ChronoDuration::days(1)),
    );

    let (first, failed) = run_job(&job).await?;
    assert!(!failed, "{}", first.summary);
    assert_eq!(receiver.batches(), vec![500; 20]);
    assert_eq!(first.records_processed, 10_000);
    assert!(
        first.summary.contains("in 20 batch(es) of 1 export(s)"),
        "{}",
        first.summary
    );
    assert_eq!(state_of(&pool, export).await?.0, 10_000);
    let (second, _) = run_job(&job).await?;
    assert_eq!(second.records_processed, 250, "{}", second.summary);
    assert_eq!(receiver.batches().len(), 21);
    assert_eq!(state_of(&pool, export).await?.0, 10_250);
    // Nothing more: nothing is sent twice.
    let (third, _) = run_job(&job).await?;
    assert_eq!(third.records_processed, 0);
    assert_eq!(receiver.batches().len(), 21);
    Ok(())
}

/// An export goes on from the last entry it read, so it reads where the audit log is written, also
/// where other reads go to a copy (`CLICKHOUSE_READ_HOST`), which may lack the newest (#20441).
#[tokio::test]
async fn an_export_reads_where_the_audit_log_is_written() -> TestResult {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let project = insert_project(&pool, "Enterprise").await?;
    let kept_until = now + ChronoDuration::days(30);
    let recorded_at = now - ChronoDuration::minutes(10);
    record_entries(&ch, project, 3, recorded_at, kept_until).await?;
    let receiver = Receiver::answering(200);
    let url = serve(receiver.clone()).await?;
    let (id, starts_at) = (Uuid::new_v4(), now - ChronoDuration::hours(1));
    let export = insert_export(&pool, id, Some(project), webhook(&url), starts_at).await?;

    let server = db.server();
    let ch = ClickHouseClient::new(ClickHouseConfig {
        database: db.database().to_string(),
        username: server.username.clone(),
        password: server.password.clone(),
        // Nobody answers there.
        read_endpoint: Some(ClickHouseReadEndpoint {
            url: "http://127.0.0.1:1".to_string(),
            username: String::new(),
            password: String::new(),
        }),
        ..ClickHouseConfig::new(server.base_url.clone())
    })?;
    let license = license(now - ChronoDuration::days(1));
    let (run, failed) = run_job(&executor(&pool, &ch, EnvSource::new(), license)).await?;
    assert!(!failed, "{}", run.summary);
    assert_eq!(receiver.batches(), vec![3]);
    assert_eq!(state_of(&pool, export).await?, (3, None, 0));
    Ok(())
}

#[tokio::test]
async fn nothing_is_exported_without_a_license_or_off_the_enterprise_plan() -> TestResult {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let project = insert_project(&pool, "Growth").await?;
    record_entries(
        &ch,
        project,
        3,
        now - ChronoDuration::minutes(10),
        now + ChronoDuration::days(30),
    )
    .await?;
    let receiver = Receiver::answering(200);
    let url = serve(receiver.clone()).await?;
    let hour_ago = now - ChronoDuration::hours(1);
    let export = insert_export(
        &pool,
        Uuid::new_v4(),
        Some(project),
        webhook(&url),
        hour_ago,
    )
    .await?;
    let second = insert_export(
        &pool,
        Uuid::new_v4(),
        Some(project),
        webhook(&url),
        hour_ago,
    )
    .await?;
    // Self-hosted, with no license that covers audit logs: the run does nothing.
    let lapsed = license(now - ChronoDuration::days(60));
    let self_hosted = executor(&pool, &ch, EnvSource::new(), Arc::clone(&lapsed));
    let (skipped, failed) = run_job(&self_hosted).await?;
    assert!(!failed);
    assert_eq!(
        skipped.summary,
        "nothing was exported: the license does not cover audit logs"
    );
    assert!(receiver.batches().is_empty());
    // OneUptime Cloud, the project off the Enterprise plan: each export says why it waits. The
    // instance's own export belongs to no project, so no plan is asked of it: it is sent.
    let instance = insert_export(&pool, Uuid::new_v4(), None, webhook(&url), hour_ago).await?;
    let cloud_env = EnvSource::from_pairs([("BILLING_ENABLED", "true")]);
    let cloud = executor(&pool, &ch, cloud_env, lapsed);
    run_job(&cloud).await?;
    assert_eq!(receiver.batches(), vec![3]);
    assert_eq!(state_of(&pool, instance).await?, (3, None, 0));
    for id in [export, second] {
        assert_eq!(
            state_of(&pool, id).await?.1.as_deref(),
            Some(AUDIT_LOG_EXPORT_PLAN_REQUIRED_MESSAGE)
        );
    }
    run_job(&cloud).await?;
    assert_eq!(receiver.batches(), vec![3]);
    // Back on the Enterprise plan: they resume from where they stopped.
    sqlx::query(r#"UPDATE "Project" SET "planName" = 'Enterprise' WHERE _id = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;
    run_job(&cloud).await?;
    assert_eq!(receiver.batches(), vec![3, 3, 3]);
    assert_eq!(state_of(&pool, export).await?, (3, None, 0));
    assert_eq!(state_of(&pool, second).await?, (3, None, 0));
    Ok(())
}

#[tokio::test]
async fn a_failing_export_emails_its_owners_after_thirty_minutes_and_again_before_entries_are_lost(
) -> TestResult {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let project = insert_project(&pool, "Enterprise").await?;
    insert_owner(&pool, project, "owner@acme.test").await?;
    insert_owner(&pool, project, "refuse@acme.test").await?;
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug, "isMasterAdmin") VALUES ($1, 1, 'root@acme.test', 'root-admin', true)"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let month = now + ChronoDuration::days(30);
    record_entries(&ch, project, 2, now - ChronoDuration::minutes(55), month).await?;
    let receiver = Receiver::answering(200);
    let url = serve(receiver.clone()).await?;
    let hour_ago = now - ChronoDuration::hours(1);
    let export = insert_export(
        &pool,
        Uuid::new_v4(),
        Some(project),
        webhook(&url),
        hour_ago,
    )
    .await?;
    let env = EnvSource::from_pairs([("HOST", "oneuptime.test"), ("HTTP_PROTOCOL", "https")]);
    let owed = OwedMail::new(&pool, &env);
    owed.server.refuse_address("refuse@acme.test");
    let to_owner = |ending: &str| {
        let subject = format!("The audit log export \"SIEM\" {ending}");
        ("owner@acme.test".to_string(), subject)
    };
    let last_page = |owed: &OwedMail| owed.server.bodies().pop().unwrap_or_default();
    let job = executor(&pool, &ch, env, license(now - ChronoDuration::days(1)));
    // It sends what it has; then its destination refuses what follows.
    run_job(&job).await?;
    assert_eq!(receiver.batches(), vec![2]);
    record_entries(&ch, project, 2, now - ChronoDuration::minutes(50), month).await?;
    *receiver.status.lock() = 400;
    // It has failed for forty minutes; its last failure was before the thirty-minute mark.
    failing(
        &pool,
        export,
        now - ChronoDuration::minutes(40),
        now - ChronoDuration::minutes(15),
    )
    .await?;
    let (run, failed) = run_job(&job).await?;
    assert!(!failed, "a destination that fails does not fail the run");
    assert!(
        run.summary
            .ends_with("1 export(s) failed at their destination"),
        "{}",
        run.summary
    );
    // An owner whose address does not work keeps nobody else from being told.
    let mut told = vec![to_owner("is failing")];
    assert_eq!(owed.run().await?.len(), 1);
    assert_eq!(owed.server.taken(), told);
    let page = last_page(&owed);
    for text in [
        "Export failing",
        "oneuptime.test",
        "SIEM",
        "Webhook",
        "owner of the project Audited",
        &format!("https://oneuptime.test/dashboard/{project}/settings/audit-logs/export"),
    ] {
        assert!(page.contains(text), "{text} is not in {page}");
    }
    let (exported, last_error, failures) = state_of(&pool, export).await?;
    assert_eq!(exported, 2);
    assert!(last_error.is_some());
    assert_eq!(failures, 4);

    // The next failure in the same run of failures says nothing new.
    due_now(&pool, export).await?;
    run_job(&job).await?;
    assert_eq!(owed.run().await?.len(), 1);
    assert_eq!(owed.server.taken(), told);

    // Their address takes email again: a later run tells them, and nobody else once more.
    owed.server.take_every_address();
    told.push(("refuse@acme.test".to_string(), told[0].1.clone()));
    assert_eq!(owed.emails().await?, told);
    sqlx::query(
        r#"DELETE FROM "TeamMember"
           WHERE "userId" = (SELECT _id FROM "User" WHERE email = 'refuse@acme.test')"#,
    )
    .execute(&pool)
    .await?;

    // An entry it has not sent is deleted within a day; the try before this one was twenty
    // minutes ago, before the day-ahead mark: the email that entries are about to be lost.
    let in_a_day = now + ChronoDuration::hours(24) - ChronoDuration::minutes(10);
    record_entries(&ch, project, 1, now - ChronoDuration::minutes(45), in_a_day).await?;
    failing(
        &pool,
        export,
        now - ChronoDuration::minutes(40),
        now - ChronoDuration::minutes(20),
    )
    .await?;
    run_job(&job).await?;
    told.push(to_owner("will start losing entries"));
    assert_eq!(owed.emails().await?, told);
    let page = last_page(&owed);
    assert!(page.contains("Entries about to be lost"), "{page}");

    // Settings that cannot be read fail before any batch: the oldest entry not sent is read
    // from the audit log. Here and below it began to fail anew.
    let unreadable = ou_crypto::encrypt_with_salt(
        r#"{"authHeaderValue":"secret"}"#,
        "another-encryption-secret",
        b"audit-s1",
    );
    sqlx::query(r#"UPDATE "AuditLogExport" SET secrets = $2 WHERE _id = $1"#)
        .bind(export)
        .bind(&unreadable)
        .execute(&pool)
        .await?;
    failing(
        &pool,
        export,
        now - ChronoDuration::minutes(41),
        now - ChronoDuration::minutes(35),
    )
    .await?;
    run_job(&job).await?;
    told.push(to_owner("will start losing entries"));
    assert_eq!(owed.emails().await?, told);
    let page = last_page(&owed);
    assert!(page.contains("Oldest entry not sent: "), "{page}");
    assert_eq!(
        state_of(&pool, export).await?.1.as_deref(),
        Some("Failed to decrypt stored secrets")
    );

    // With nothing waiting to be sent, it is failing, and no entry is about to be lost.
    sqlx::query(r#"UPDATE "AuditLogExport" SET "startsAt" = $2 WHERE _id = $1"#)
        .bind(export)
        .bind(now)
        .execute(&pool)
        .await?;
    failing(
        &pool,
        export,
        now - ChronoDuration::minutes(42),
        now - ChronoDuration::minutes(35),
    )
    .await?;
    run_job(&job).await?;
    told.push(to_owner("is failing"));
    assert_eq!(owed.emails().await?, told);
    let page = last_page(&owed);
    let kept = "Nothing is lost yet: the audit log keeps each entry for 30 days.";
    assert!(page.contains(kept), "{page}");

    // Its owners cannot be read: the export goes on failing, and a later run tells them.
    sqlx::query(r#"ALTER TABLE "TeamPermission" RENAME TO "TeamPermissionGone""#)
        .execute(&pool)
        .await?;
    failing(
        &pool,
        export,
        now - ChronoDuration::minutes(43),
        now - ChronoDuration::minutes(35),
    )
    .await?;
    let (run, failed) = run_job(&job).await?;
    assert!(!failed, "{}", run.summary);
    assert_eq!(owed.run().await?.len(), 1);
    assert_eq!(owed.server.taken(), told);
    sqlx::query(r#"ALTER TABLE "TeamPermissionGone" RENAME TO "TeamPermission""#)
        .execute(&pool)
        .await?;
    told.push(to_owner("is failing"));
    assert_eq!(owed.emails().await?, told);

    // It sends again before anybody was told that it did not: nobody is.
    failing(
        &pool,
        export,
        now - ChronoDuration::minutes(44),
        now - ChronoDuration::minutes(35),
    )
    .await?;
    run_job(&job).await?;
    sqlx::query(r#"UPDATE "AuditLogExport" SET "failingSince" = NULL WHERE _id = $1"#)
        .bind(export)
        .execute(&pool)
        .await?;
    assert_eq!(owed.emails().await?, told);

    // The instance's export tells the master admins.
    sqlx::query(SWITCH_OFF).bind(export).execute(&pool).await?;
    let instance = insert_export(&pool, Uuid::new_v4(), None, webhook(&url), hour_ago).await?;
    failing(
        &pool,
        instance,
        now - ChronoDuration::minutes(40),
        now - ChronoDuration::minutes(35),
    )
    .await?;
    run_job(&job).await?;
    let subject =
        "The audit log export \"SIEM\" of your OneUptime instance will start losing entries";
    let to_admin = ("root@acme.test".to_string(), subject.to_string());
    told.push(to_admin.clone());
    assert_eq!(owed.emails().await?, told);
    let page = last_page(&owed);
    let link = "https://oneuptime.test/admin/settings/audit-log-export";
    assert!(page.contains(link), "{page}");
    // Without a host, its link is left out, as Node left it.
    let hostless = OwedMail::new(&pool, &EnvSource::new());
    failing(
        &pool,
        instance,
        now - ChronoDuration::minutes(41),
        now - ChronoDuration::minutes(35),
    )
    .await?;
    run_job(&job).await?;
    assert_eq!(hostless.emails().await?, [to_admin]);
    let page = last_page(&hostless);
    assert!(!page.contains("Open Audit Log Export"), "{page}");
    Ok(())
}

#[tokio::test]
async fn one_worker_at_a_time_sends_an_export_and_stops_when_it_is_no_longer_its_own() -> TestResult
{
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let project = insert_project(&pool, "Enterprise").await?;
    record_entries(
        &ch,
        project,
        1_200,
        now - ChronoDuration::minutes(10),
        now + ChronoDuration::days(30),
    )
    .await?;
    let receiver = Receiver::answering(200);
    let url = serve(receiver.clone()).await?;
    let hour_ago = now - ChronoDuration::hours(1);
    let export = insert_export(
        &pool,
        Uuid::new_v4(),
        Some(project),
        webhook(&url),
        hour_ago,
    )
    .await?;
    let store = store_of(&pool, &ch);
    let semaphore: &'static Semaphore = Box::leak(Box::new(Semaphore::in_process()));
    let options = |semaphore: &'static Semaphore| AuditLogExportRunOptions {
        is_exporting_active: true,
        is_billing_enabled: false,
        semaphore,
        run_budget: Duration::from_secs(240),
        retry_delay: Duration::from_millis(10),
        lock_timeout: Duration::from_millis(600),
    };
    assert!(format!("{:?}", options(semaphore)).contains("is_exporting_active: true"));
    // Another worker holds its lock: it is not sent.
    let held = semaphore
        .lock(LockRequest::new(
            AUDIT_LOG_EXPORT_LOCK_NAMESPACE,
            export.to_string(),
        ))
        .await?;
    let locked = store
        .run_pending_audit_exports(options(semaphore), now)
        .await?;
    assert_eq!((locked.exports, locked.batches), (0, 0));
    assert!(receiver.batches().is_empty());
    semaphore.release(&held).await?;
    // A run with no time left starts nothing.
    let out_of_time = AuditLogExportRunOptions {
        run_budget: Duration::ZERO,
        ..options(semaphore)
    };
    let late = store.run_pending_audit_exports(out_of_time, now).await?;
    assert_eq!((late.exports, late.batches), (0, 0));
    // Its cursor moved while the first batch was delivered: the run stops after it.
    *receiver.on_batch.lock() = Some((pool.clone(), MOVE_CURSOR, export));
    let moved = store
        .run_pending_audit_exports(options(semaphore), now)
        .await?;
    assert_eq!(moved.batches, 1);
    // The lock ran out while a batch was delivered: the run stops after it.
    sqlx::query(r#"UPDATE "AuditLogExport" SET "cursorCreatedAt" = NULL, "cursorEntryId" = NULL WHERE _id = $1"#)
        .bind(export)
        .execute(&pool)
        .await?;
    *receiver.delay.lock() = Duration::from_millis(900);
    let lost = store
        .run_pending_audit_exports(options(semaphore), now)
        .await?;
    assert_eq!(lost.batches, 1);
    *receiver.delay.lock() = Duration::ZERO;
    sqlx::query(SWITCH_OFF).bind(export).execute(&pool).await?;

    // Settings that cannot be read, failing for forty minutes.
    let unreadable = insert_export(
        &pool,
        Uuid::new_v4(),
        Some(project),
        webhook(&url),
        hour_ago,
    )
    .await?;
    sqlx::query(r#"UPDATE "AuditLogExport" SET secrets = 'not-json' WHERE _id = $1"#)
        .bind(unreadable)
        .execute(&pool)
        .await?;
    failing(
        &pool,
        unreadable,
        now - ChronoDuration::minutes(40),
        now - ChronoDuration::minutes(35),
    )
    .await?;
    let refused = store
        .run_pending_audit_exports(options(semaphore), now)
        .await?;
    assert_eq!((refused.destination_failures, refused.failed), (1, 0));
    // With the audit log out of reach too, the email reckons from when the failures began.
    let dead = store_of(
        &pool,
        &ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?,
    );
    insert_owner(&pool, project, "owner@acme.test").await?;
    failing(
        &pool,
        unreadable,
        now - ChronoDuration::minutes(41),
        now - ChronoDuration::minutes(35),
    )
    .await?;
    let blind = dead
        .run_pending_audit_exports(options(semaphore), now)
        .await?;
    assert_eq!(blind.destination_failures, 1);
    let owed = OwedMail::new(&pool, &EnvSource::new());
    let subject = "The audit log export \"SIEM\" is failing";
    let told = [("owner@acme.test".to_string(), subject.to_string())];
    assert_eq!(owed.emails().await?, told);
    let page = owed.server.bodies().concat();
    let kept = "the audit log starts deleting them from about";
    assert!(page.contains(kept), "{page}");
    sqlx::query(SWITCH_OFF)
        .bind(unreadable)
        .execute(&pool)
        .await?;

    // An audit log that cannot be read stops the export, and the run says so.
    let blocked = insert_export(
        &pool,
        Uuid::new_v4(),
        Some(project),
        webhook(&url),
        hour_ago,
    )
    .await?;
    let failed = dead
        .run_pending_audit_exports(options(semaphore), now)
        .await?;
    assert_eq!(failed.failed, 1);
    assert!(failed
        .first_error
        .is_some_and(|e| e.contains("the audit log could not be read")));
    // So does an export whose row cannot be read.
    sqlx::query(
        r#"ALTER TABLE "AuditLogExport" RENAME COLUMN "consecutiveFailureCount" TO "failures""#,
    )
    .execute(&pool)
    .await?;
    let unreadable_row = store
        .run_pending_audit_exports(options(semaphore), now)
        .await?;
    assert_eq!(unreadable_row.failed, 1);
    sqlx::query(
        r#"ALTER TABLE "AuditLogExport" RENAME COLUMN "failures" TO "consecutiveFailureCount""#,
    )
    .execute(&pool)
    .await?;
    // Valkey not reached for its lock: the export is not sent, and the run says so.
    if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
        let client =
            fred::types::Builder::from_config(fred::types::config::Config::from_url(&url)?)
                .with_performance_config(|performance| {
                    performance.default_command_timeout = Duration::from_millis(300);
                })
                .build()?;
        client.init().await?;
        client.quit().await?;
        let unreachable: &'static Semaphore = Box::leak(Box::new(Semaphore::new(client)));
        let refused = store
            .run_pending_audit_exports(options(unreachable), now)
            .await?;
        assert_eq!(refused.failed, 1);
        assert!(refused
            .first_error
            .is_some_and(|e| e.contains("it was not sent this run")));
    }
    sqlx::query(SWITCH_OFF).bind(blocked).execute(&pool).await?;

    // An export switched off while the run waits to start it is left alone. The first four
    // start together and take their time; the first batch switches the fifth off.
    let mut ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
    ids.sort();
    for id in &ids {
        insert_export(&pool, *id, Some(project), webhook(&url), hour_ago).await?;
    }
    *receiver.delay.lock() = Duration::from_millis(200);
    *receiver.on_batch.lock() = Some((pool.clone(), SWITCH_OFF, ids[4]));
    let waited = store
        .run_pending_audit_exports(options(semaphore), now)
        .await?;
    assert_eq!(waited.exports, 4);
    assert_eq!(state_of(&pool, ids[4]).await?.0, 0);

    // So is one deleted meanwhile.
    for id in &ids[..4] {
        sqlx::query(SWITCH_OFF).bind(*id).execute(&pool).await?;
    }
    let mut ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
    ids.sort();
    for id in &ids {
        insert_export(&pool, *id, Some(project), webhook(&url), hour_ago).await?;
    }
    *receiver.on_batch.lock() = Some((pool.clone(), DELETE, ids[4]));
    let deleted = store
        .run_pending_audit_exports(options(semaphore), now)
        .await?;
    assert_eq!(deleted.exports, 4);
    assert_eq!(state_of(&pool, ids[4]).await?.0, 0);
    Ok(())
}

#[tokio::test]
async fn a_file_destination_waits_for_a_full_batch_or_a_five_minute_old_entry() -> TestResult {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let project = insert_project(&pool, "Enterprise").await?;
    record_entries(
        &ch,
        project,
        3,
        now - ChronoDuration::minutes(2),
        now + ChronoDuration::days(30),
    )
    .await?;
    // A bucket nobody can reach: a delivery would fail and say so.
    let bucket = (
        "s3",
        json!({ "bucket": "audit", "region": "us-east-1", "endpoint": "http://127.0.0.1:1" }),
    );
    let hour_ago = now - ChronoDuration::hours(1);
    let files = insert_export(&pool, Uuid::new_v4(), Some(project), bucket, hour_ago).await?;
    // An export from a date still to come reads nothing yet.
    let later = insert_export(
        &pool,
        Uuid::new_v4(),
        Some(project),
        webhook("http://127.0.0.1:1/audit"),
        now + ChronoDuration::hours(1),
    )
    .await?;
    let job = executor(
        &pool,
        &ch,
        EnvSource::new(),
        license(now - ChronoDuration::days(1)),
    );
    let (run, failed) = run_job(&job).await?;
    assert!(!failed, "{}", run.summary);
    assert_eq!(run.records_processed, 0);
    assert_eq!(state_of(&pool, files).await?, (0, None, 0));
    assert_eq!(state_of(&pool, later).await?, (0, None, 0));
    Ok(())
}

/// A syslog receiver that takes the connection and nothing that comes over it (a load balancer with
/// no server behind it), or whose port is closed, has none of the entries: the export says what to
/// check, keeps its place, and sends the same entries once the receiver is back.
#[tokio::test]
async fn entries_a_syslog_receiver_did_not_take_are_sent_when_it_is_back() -> TestResult {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let store = store_of(&pool, &ch);
    store.set_backup_env(EnvSource::from_pairs([("HOST", "oneuptime.example.com")]));
    let semaphore = Semaphore::in_process();
    let run = || {
        store.run_pending_audit_exports(
            AuditLogExportRunOptions {
                is_exporting_active: true,
                is_billing_enabled: false,
                semaphore: &semaphore,
                run_budget: Duration::from_secs(60),
                retry_delay: Duration::from_millis(1),
                lock_timeout: Duration::from_secs(60),
            },
            now,
        )
    };

    // The three tries of a run find a receiver that resets at once, then one that goes away while
    // it reads. The next run finds one that reads to the end.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let tcp = listener.local_addr()?.port();
    let receiver = tokio::spawn(async move {
        for bytes in [0, 0, 10] {
            let (mut socket, _) = listener.accept().await?;
            socket.read_exact(&mut vec![0; bytes]).await?;
            socket.set_zero_linger()?;
        }
        let (mut socket, _) = listener.accept().await?;
        let mut got = String::new();
        socket.read_to_string(&mut got).await?;
        std::io::Result::Ok(got)
    });
    let socket = UdpSocket::bind("127.0.0.1:0").await?;
    let udp = socket.local_addr()?.port();
    drop(socket);
    let receiving = |protocol: &str, port: u16| json!({ "host": "127.0.0.1", "port": port, "protocol": protocol, "framing": "newline" });
    let mut exports = Vec::new();
    // One entry a run is the usual case, and over UDP the one in which nothing else is sent that
    // would hear that the port is closed.
    for (config, count) in [(receiving("tcp", tcp), 3), (receiving("udp", udp), 1)] {
        let project = insert_project(&pool, "Enterprise").await?;
        let (at, kept_until) = (
            now - ChronoDuration::minutes(10),
            now + ChronoDuration::days(30),
        );
        record_entries(&ch, project, count, at, kept_until).await?;
        let from = now - ChronoDuration::hours(1);
        let destination = ("syslog", config);
        exports.push(insert_export(&pool, Uuid::new_v4(), Some(project), destination, from).await?);
    }

    let refused = run().await?;
    assert_eq!((refused.delivered, refused.destination_failures), (0, 2));
    for (export, words) in exports.iter().zip([
        format!("The connection to the syslog receiver at 127.0.0.1:{tcp} failed (E"),
        format!("Nothing receives syslog over UDP at 127.0.0.1:{udp}: its host answered that the port is closed (ECONNREFUSED)."),
    ]) {
        let (sent, error, failures) = state_of(&pool, *export).await?;
        assert_eq!((sent, failures), (0, 1));
        assert!(error.as_deref().is_some_and(|error| error.starts_with(&words)), "{error:?}");
        let cursor: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "cursorEntryId" FROM "AuditLogExport" WHERE _id = $1"#,
        )
        .bind(export)
        .fetch_one(&pool)
        .await?;
        assert_eq!(cursor, None, "{words}");
        due_now(&pool, *export).await?;
    }

    let socket = UdpSocket::bind(("127.0.0.1", udp)).await?;
    let sent = run().await?;
    assert_eq!((sent.delivered, sent.destination_failures), (4, 0));
    let mut datagram = vec![0; 65_535];
    let length = socket.recv(&mut datagram).await?;
    let got = receiver.await??;
    assert_eq!(got.lines().count(), 3);
    let entry = " oneuptime.example.com oneuptime - audit-log - {\"schemaVersion\":2,\"id\":";
    for message in got
        .lines()
        .chain([std::str::from_utf8(&datagram[..length])?])
    {
        assert!(
            message.starts_with("<110>1 ") && message.contains(entry),
            "{message}"
        );
    }
    for (export, count) in exports.iter().zip([3, 1]) {
        assert_eq!(state_of(&pool, *export).await?, (count, None, 0));
    }
    Ok(())
}

#[test]
fn a_batch_is_what_the_destination_takes() {
    assert_eq!(
        audit_export_destination("webhook"),
        ("Webhook".to_string(), 500, 512 * 1024, true)
    );
    assert_eq!(
        audit_export_destination("syslog"),
        ("Syslog".to_string(), 500, 4 * 1024 * 1024, true)
    );
    assert_eq!(
        audit_export_destination("azure-blob-storage"),
        (
            "Azure Blob Storage".to_string(),
            5000,
            16 * 1024 * 1024,
            false
        )
    );
    assert_eq!(
        audit_export_destination("ftp"),
        ("ftp".to_string(), 5000, 16 * 1024 * 1024, false)
    );
    let entry =
        |id: &str| json!({ "_id": id, "createdAt": "2026-01-01 00:00:00", "action": "Create" });
    let rows = vec![
        json!({ "createdAt": "2026-01-01 00:00:00" }),
        json!({ "_id": "no-date" }),
        entry("a"),
        entry("b"),
        entry("c"),
    ];
    // Entries that cannot be read are left out; the rest fill the batch up to its bytes, and
    // the first always goes, however large.
    let all = audit_export_batch(&rows, 2, usize::MAX);
    assert_eq!(
        all.iter().map(|record| record.id()).collect::<Vec<_>>(),
        vec!["a", "b", "c"]
    );
    let one = audit_export_batch(&rows, 2, 1);
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].id(), "a");
}

#[test]
fn the_failure_emails_say_what_node_said() {
    let now = Utc::now();
    let since = now - ChronoDuration::hours(1);
    assert_eq!(
        audit_export_failure_notice(since, Some(now - ChronoDuration::minutes(45)), now, None),
        Some(AuditExportFailureNotice::Failing)
    );
    assert_eq!(
        audit_export_failure_notice(since, Some(now - ChronoDuration::minutes(5)), now, None),
        None
    );
    assert_eq!(
        audit_export_failure_notice(now - ChronoDuration::minutes(5), None, now, None),
        None
    );
    let lost = build_audit_export_failure_email(&AuditExportFailureFacts {
        notice: AuditExportFailureNotice::LosingEntries,
        export_name: "",
        destination_title: "Syslog".to_string(),
        is_instance_export: true,
        failing_since: since,
        oldest_unsent_at: Some(since),
        entries_lost_at: Some(now - ChronoDuration::minutes(1)),
        now,
        error: "refused",
        retention_in_days: 3,
    });
    assert_eq!(
        lost.subject,
        "An audit log export of your OneUptime instance is losing entries"
    );
    assert_eq!(lost.badge_text, "Entries being lost");
    assert!(lost.remediation.starts_with("Fix the destination now"));
    assert!(lost
        .details
        .iter()
        .any(|(title, _)| title == "Entries lost since: "));
    let waiting = build_audit_export_failure_email(&AuditExportFailureFacts {
        notice: AuditExportFailureNotice::Failing,
        export_name: "SIEM",
        destination_title: "Webhook".to_string(),
        is_instance_export: true,
        failing_since: since,
        oldest_unsent_at: None,
        entries_lost_at: None,
        now,
        error: "refused",
        retention_in_days: 30,
    });
    assert!(waiting
        .remediation
        .contains("for as long as that project's retention"));
    let project = build_audit_export_failure_email(&AuditExportFailureFacts {
        notice: AuditExportFailureNotice::Failing,
        export_name: "SIEM",
        destination_title: "Webhook".to_string(),
        is_instance_export: false,
        failing_since: since,
        oldest_unsent_at: None,
        entries_lost_at: Some(now + ChronoDuration::days(20)),
        now,
        error: "refused",
        retention_in_days: 30,
    });
    assert!(project
        .remediation
        .contains("starts deleting them from about"));
    let kept = build_audit_export_failure_email(&AuditExportFailureFacts {
        notice: AuditExportFailureNotice::Failing,
        export_name: "SIEM",
        destination_title: "Webhook".to_string(),
        is_instance_export: false,
        failing_since: since,
        oldest_unsent_at: None,
        entries_lost_at: None,
        now,
        error: "refused",
        retention_in_days: 30,
    });
    assert!(kept.remediation.contains("keeps each entry for 30 days"));
}

#[tokio::test]
async fn a4_t5_10_per_export_ssrf_private_network_policy() -> TestResult {
    // 1. Env/billing derivation matches DataSourceEgressGuard (`should_block_private_addresses`).
    let self_hosted_default =
        PgGovernanceStore::audit_export_ssrf_policy_from_env(&EnvSource::new(), false);
    assert!(
        self_hosted_default.allow_private_networks,
        "self-hosted default must allow private-network SIEM/MinIO/Syslog audit exports"
    );
    let self_hosted_blocked = PgGovernanceStore::audit_export_ssrf_policy_from_env(
        &EnvSource::from_pairs([("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true")]),
        false,
    );
    assert!(!self_hosted_blocked.allow_private_networks);
    let cloud_even_if_false = PgGovernanceStore::audit_export_ssrf_policy_from_env(
        &EnvSource::from_pairs([("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false")]),
        true,
    );
    assert!(
        !cloud_even_if_false.allow_private_networks,
        "Cloud mode must always block private networks on project exports"
    );

    // 2. Per-export derivation: instance exports allow private networks even when project policy blocks them,
    //    while loopback and metadata remain forbidden for everyone.
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let store = PgGovernanceStore::new(pool, ch, None);
    store.set_webhook_ssrf_policy(cloud_even_if_false);

    let project_policy = store.audit_export_ssrf_policy(false);
    assert!(!project_policy.allow_private_networks);
    assert!(project_policy
        .validate_hostname("siem.internal.cluster.local")
        .is_err());

    let instance_policy = store.audit_export_ssrf_policy(true);
    assert!(instance_policy.allow_private_networks);
    assert!(
        instance_policy
            .validate_hostname("siem.internal.cluster.local")
            .is_ok(),
        "instance audit export must allow private cluster-internal hostnames"
    );
    assert!(
        instance_policy.validate_hostname("localhost").is_err(),
        "instance audit export must still block loopback"
    );
    assert!(
        instance_policy
            .validate_url_and_ips(
                "http://169.254.169.254/latest/meta-data/",
                &["169.254.169.254".parse()?],
            )
            .is_err(),
        "instance audit export must still block cloud metadata IP"
    );
    assert!(
        instance_policy
            .validate_url_and_ips("http://10.20.30.40/audit", &["10.20.30.40".parse()?])
            .is_ok(),
        "instance audit export must allow RFC 1918 private IP"
    );
    Ok(())
}

/// What a workflow ran as when it changed a record, and with whose permissions, is in the change's
/// audit log entry, and an export of version 3 delivers it (#16865). The entry of anybody else's
/// change says nothing of it.
#[tokio::test]
async fn what_a_workflow_ran_as_is_recorded_and_exported() -> TestResult {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool, "Enterprise").await?;
    let now = Utc::now();
    let license = Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            enterprise_edition_first_seen_at: Some(now - ChronoDuration::days(1)),
            ..LicenseInputs::default()
        })),
        TrustedLicenseKeyRing::empty(),
    ));
    let recorder = PgAuditLogRecorder::new(pool.clone(), ch.clone(), Arc::clone(&license), true);

    let wf_id = Uuid::new_v4();
    let giver_user_id = Uuid::new_v4();
    let workflow_event = AuditEvent {
        table_name: "Monitor".to_string(),
        operation: "create".to_string(),
        record_id: Uuid::new_v4().to_string(),
        tenant_id: Some(project_id.to_string()),
        user_id: None,
        actor_type: "Workflow".to_string(),
        actor_id: Some(wf_id.to_string()),
        api_key_name: None,
        mcp_client_name: None,
        workflow_name: Some("Auto Remediate".to_string()),
        workflow_run_as_audit: Some(WorkflowRunAsAudit {
            run_as: "CustomRole".to_string(),
            custom_role_name: Some("Deploy Bot".to_string()),
            given_by_user_id: Some(giver_user_id.to_string()),
            given_by_api_key_id: None,
            given_by_name: Some("Alice Admin".to_string()),
        }),
    };
    assert!(recorder.record_event(&workflow_event, now).await?);

    let user_event = AuditEvent {
        actor_type: "User".to_string(),
        actor_id: None,
        workflow_name: None,
        record_id: Uuid::new_v4().to_string(),
        ..workflow_event.clone()
    };
    assert!(recorder.record_event(&user_event, now).await?);
    store_queued_entries(&pool, &ch).await?;

    // Capture raw JSON bodies delivered to a local v3 webhook export destination.
    let captured: Arc<Mutex<Vec<String>>> = Arc::default();
    let cap_clone = Arc::clone(&captured);
    let app = Router::new().route(
        "/audit-v3",
        post(move |body: String| {
            let cap = Arc::clone(&cap_clone);
            async move {
                cap.lock().push(body);
                StatusCode::OK
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/audit-v3", listener.local_addr()?);
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let export_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AuditLogExport" (
               _id, version, "projectId", name, "destinationType", "isEnabled",
               "schemaVersion", "startsAt", config, secrets
           )
           VALUES ($1, 1, $2, 'v3-export', 'webhook', true, 3, $3, $4, '{}'::jsonb)"#,
    )
    .bind(export_id)
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(1))
    .bind(json!({ "url": endpoint, "bodyFormat": "ndjson" }))
    .execute(&pool)
    .await?;

    let store = PgGovernanceStore::new(pool.clone(), ch.clone(), None);
    store.set_webhook_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    let semaphore = Semaphore::in_process();
    let opts = AuditLogExportRunOptions {
        is_exporting_active: true,
        is_billing_enabled: true,
        semaphore: &semaphore,
        run_budget: Duration::from_secs(60),
        retry_delay: Duration::from_millis(10),
        lock_timeout: Duration::from_secs(60),
    };
    // An entry is timed as it is stored, and sent once nothing older can still come.
    let settled = now + ChronoDuration::minutes(5);
    let stats = store.run_pending_audit_exports(opts, settled).await?;
    assert_eq!(stats.delivered, 2);

    let payloads = captured.lock().clone();
    assert_eq!(payloads.len(), 1);
    let records: Vec<Value> = payloads[0]
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(records.len(), 2);

    let wf_rec = records
        .iter()
        .find(|r| r["userType"] == "Workflow")
        .ok_or("missing Workflow export record")?;
    assert_eq!(wf_rec["schemaVersion"], 3);
    assert_eq!(wf_rec["workflowId"], wf_id.to_string());
    assert_eq!(wf_rec["workflowName"], "Auto Remediate");
    assert_eq!(wf_rec["workflowRunAs"], "CustomRole");
    assert_eq!(wf_rec["workflowRunAsCustomRoleName"], "Deploy Bot");
    assert_eq!(
        wf_rec["workflowRunAsGiverUserId"],
        giver_user_id.to_string()
    );
    assert_eq!(wf_rec["workflowRunAsGiverApiKeyId"], Value::Null);
    assert_eq!(wf_rec["workflowRunAsGiverName"], "Alice Admin");

    let user_rec = records
        .iter()
        .find(|r| r["userType"] == "User")
        .ok_or("missing User export record")?;
    assert_eq!(user_rec["workflowRunAs"], Value::Null);
    assert_eq!(user_rec["workflowRunAsCustomRoleName"], Value::Null);
    assert_eq!(user_rec["workflowRunAsGiverUserId"], Value::Null);
    assert_eq!(user_rec["workflowRunAsGiverApiKeyId"], Value::Null);
    assert_eq!(user_rec["workflowRunAsGiverName"], Value::Null);

    srv.abort();
    Ok(())
}
