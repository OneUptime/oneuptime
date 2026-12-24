//! `Rum:ProcessSessionErasureRequests` against a real ClickHouse, PostgreSQL
//! and Valkey: recordings, their correlated telemetry and their product
//! analytics are written as ingest writes them, a request is made as the
//! Dashboard makes it, the job runs as the worker runs it, and what the
//! request names is gone - every other session's rows are kept. The cases
//! are Node's (`SessionReplayErasure.test.ts`,
//! `SessionReplayErasureClickhouse.test.ts`, `SessionReplayErasureTraceIds.test.ts`,
//! `RumProductAnalyticsErasureJob.test.ts`, `SessionReplayErasureCoversTraits.test.ts`).

use crate::common::{
    clickhouse_with, deps, run_job, unreachable_clickhouse, write_unchecked, AnyError, TestResult,
};
use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Duration, Utc};
use ou_blob::{BlobBackendConfig, BlobError, BlobStore};
use ou_cache::{CacheBackend, CacheError, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_telemetry::exception::extract_exceptions_from_span;
use ou_telemetry::otlp_codec::{
    decode_traces_json, span_to_row, RowMaterializeContext, ScalarEntityKeys,
};
use ou_telemetry_jobs::rum::erasure::{
    ProcessSessionErasureRequests, MAX_ERASURE_ATTEMPTS, PROCESS_SESSION_ERASURE_REQUESTS,
};
use ou_telemetry_jobs::rum::tombstone::{erased_sessions_key, erasure_user_keys_key};
use ou_telemetry_jobs::rum::user_keys::build_user_key_with;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::session_replay_session_blob_prefix;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const RETENTION_DATE: &str = "2099-01-01 00:00:00";
const SECRET: &str = "erasure-test-secret";
const PREVIOUS_SECRET: &str = "erasure-test-previous-secret";

/// The tables an erasure reads and deletes from.
const ERASURE_TABLES: &[&str] = &[
    "RumSessionV1",
    "RumSessionChunkV1",
    "LogItemV3",
    "SpanItemV3",
    "ExceptionItemV3",
    "RumProductAnalyticsSessionV1",
    "RumProductAnalyticsEventV1",
    "RumProductAnalyticsUserV1",
];

#[derive(Debug, Default)]
struct Mailbox {
    sent: Mutex<Vec<EmailMessage>>,
}

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if let Ok(mut sent) = self.0.sent.lock() {
            sent.push(message.clone());
        }
        Ok(Some(format!("msg-{}", Uuid::new_v4().simple())))
    }
}

#[async_trait]
impl MailTransports for ToMailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<std::time::Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(ToMailbox(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(ToMailbox(Arc::clone(&self.0)))
    }
}

/// The worker's stores: PostgreSQL, ClickHouse, the test Valkey, a mailbox
/// for what the owners are told, and the secrets user keys are made with.
fn erasure_deps(
    pool: &PgPool,
    ch: &ClickHouseClient,
    valkey: &Arc<ValkeyCacheBackend>,
    mailbox: &Arc<Mailbox>,
) -> ExecutorDeps {
    let base = deps(pool);
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&base.service))),
        Arc::new(ToMailbox(Arc::clone(mailbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://app.example.com/admin".to_owned(),
    ));
    base.with_clickhouse(ch.clone())
        .with_valkey(Arc::clone(valkey))
        .with_env(EnvSource::from_pairs([
            ("ENCRYPTION_SECRET", SECRET),
            ("ENCRYPTION_SECRET_PREVIOUS", PREVIOUS_SECRET),
            ("HTTP_PROTOCOL", "https"),
            ("HOST", "app.example.com"),
        ]))
        .with_mail_service(mail)
}

fn ch_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

async fn insert(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> Result<(), AnyError> {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    ch.insert_json_each_row_bytes(table, body.as_bytes())
        .await?;
    Ok(())
}

/// How many rows of `table` `filter` picks.
async fn count(ch: &ClickHouseClient, table: &str, filter: &str) -> Result<u64, AnyError> {
    let rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT toUInt64(count()) AS n FROM {}.{table} WHERE {filter}",
            ch.database()
        ))
        .await?;
    Ok(rows
        .first()
        .and_then(|row| row.get("n"))
        .and_then(|n| {
            n.as_u64()
                .or_else(|| n.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0))
}

/// Waits, at most three minutes, until the queued deletes have left no row
/// of `table` that `filter` picks: they are mutations, run as ClickHouse
/// gets to them.
async fn wait_until_gone(ch: &ClickHouseClient, table: &str, filter: &str) -> TestResult {
    for _ in 0..360 {
        if count(ch, table, filter).await? == 0 {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    Err(format!("{table} still holds rows where {filter}").into())
}

/// A recorded session: its header, two chunks, a log and an exception
/// stamped with it, a span of a trace it alone took part in (with an
/// unstamped span and a log of that trace), its product analytics summary
/// and event. The trace's id.
#[allow(clippy::too_many_arguments)]
async fn record_session(
    ch: &ClickHouseClient,
    project: Uuid,
    application: Uuid,
    session: &str,
    started: DateTime<Utc>,
    user_key: &str,
    user_label: &str,
) -> Result<String, AnyError> {
    let project = project.to_string();
    let application = application.to_string();
    let trace = format!("{:032x}", Uuid::new_v4().as_u128());
    insert(
        ch,
        "RumSessionV1",
        &[json!({"projectId": project, "rumApplicationId": application, "primaryEntityId": application, "primaryEntityType": "RealUserMonitor", "sessionId": session, "startTime": ch_time(started), "version": 1, "isFinalized": true, "identifiedUserKey": user_key, "identifiedUserLabel": user_label, "retentionDate": RETENTION_DATE})],
    )
    .await?;
    insert(
        ch,
        "RumSessionChunkV1",
        &[
            json!({"projectId": project, "rumApplicationId": application, "sessionId": session, "tabId": "t1", "chunkIndex": 0, "version": 1, "payload": "{}", "chunkStartTime": ch_time(started), "retentionDate": RETENTION_DATE}),
            json!({"projectId": project, "rumApplicationId": application, "sessionId": session, "tabId": "t1", "chunkIndex": 1, "version": 1, "payload": "{}", "chunkStartTime": ch_time(started), "retentionDate": RETENTION_DATE}),
        ],
    )
    .await?;
    insert(
        ch,
        "SpanItemV3",
        &[
            json!({"projectId": project, "primaryEntityId": project, "sessionId": session, "traceId": trace, "spanId": "browser", "startTime": ch_time(started), "retentionDate": RETENTION_DATE}),
            // The backend span of the same trace, carrying no stamp.
            json!({"projectId": project, "primaryEntityId": project, "sessionId": "", "traceId": trace, "spanId": "backend", "startTime": ch_time(started + Duration::seconds(1)), "retentionDate": RETENTION_DATE}),
        ],
    )
    .await?;
    insert(
        ch,
        "LogItemV3",
        &[
            json!({"projectId": project, "primaryEntityId": project, "sessionId": session, "time": ch_time(started), "body": "stamped", "retentionDate": RETENTION_DATE}),
            // A backend log of the trace: OTLP logs carry no session.
            json!({"projectId": project, "primaryEntityId": project, "sessionId": "", "traceId": trace, "time": ch_time(started), "body": "of the trace", "retentionDate": RETENTION_DATE}),
        ],
    )
    .await?;
    insert(
        ch,
        "ExceptionItemV3",
        &[json!({"projectId": project, "primaryEntityId": project, "sessionId": session, "time": ch_time(started), "message": "boom", "retentionDate": RETENTION_DATE})],
    )
    .await?;
    insert(
        ch,
        "RumProductAnalyticsSessionV1",
        &[json!({"projectId": project, "rumApplicationId": application, "sessionId": session, "startTime": ch_time(started), "identifiedUserKey": user_key})],
    )
    .await?;
    insert(
        ch,
        "RumProductAnalyticsEventV1",
        &[json!({"projectId": project, "rumApplicationId": application, "sessionId": session, "time": ch_time(started), "identifiedUserKey": user_key, "kind": "pageview", "name": "/"})],
    )
    .await?;
    Ok(trace)
}

async fn seed_project(pool: &PgPool) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug)
               VALUES ('{id}', NOW(), NOW(), 1, 'Erasure', 'erasure-{}')"#,
            &id.simple().to_string()[..8]
        ),
    )
    .await?;
    Ok(id)
}

/// The instance's email server: SMTP, which the mailbox stands in for.
async fn configure_email_server(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, NOW(), NOW(), 1) ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local', "smtpPort" = 587,
               "smtpFromEmail" = 'alerts@oneuptime.com', "smtpFromName" = 'OneUptime'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    Ok(())
}

/// A project owner, by their team's Project Owner permission.
async fn seed_owner(pool: &PgPool, project: Uuid, email: &str) -> TestResult {
    let user = Uuid::new_v4();
    let team = Uuid::new_v4();
    let short = &user.simple().to_string()[..8];
    for sql in [
        format!(
            r#"INSERT INTO "User" ("_id", version, email, slug, name) VALUES ('{user}', 1, '{email}', 'u-{short}', 'Owner')"#
        ),
        format!(
            r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug) VALUES ('{team}', 1, '{project}', 'Owners', 'owners-{short}')"#
        ),
        format!(
            r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES (1, '{project}', '{team}', '{user}', true)"#
        ),
        format!(
            r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission) VALUES (1, '{project}', '{team}', 'ProjectOwner')"#
        ),
    ] {
        write_unchecked(pool, &sql).await?;
    }
    Ok(())
}

async fn seed_application(pool: &PgPool, project: Uuid) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    let short = &id.simple().to_string()[..8];
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "RumApplication" ("_id", version, "projectId", name, slug, "appIdentifier")
               VALUES ('{id}', 1, '{project}', 'web', 'web-{short}', 'app-{short}')"#
        ),
    )
    .await?;
    Ok(id)
}

/// A request as the Dashboard makes it: Pending, requested now.
#[allow(clippy::too_many_arguments)]
async fn request_erasure(
    pool: &PgPool,
    project: Uuid,
    application: Option<Uuid>,
    request_type: &str,
    target: Option<&str>,
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RumSessionErasureRequest" ("_id", version, "projectId", "rumApplicationId", "requestType", "targetValue", "startDate", "endDate", status, "requestedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Pending', NOW())"#,
    )
    .bind(id)
    .bind(project)
    .bind(application)
    .bind(request_type)
    .bind(target)
    .bind(start)
    .bind(end)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A request's status, attempts and counts.
async fn request_state(
    pool: &PgPool,
    id: Uuid,
) -> Result<(String, i32, i32, i32, i64, Option<String>), AnyError> {
    let row = sqlx::query(
        r#"SELECT status, attempts, "sessionsDeleted", "chunksDeleted", "productAnalyticsRowsDeleted", "failureReason" FROM "RumSessionErasureRequest" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("status")?,
        row.try_get("attempts")?,
        row.try_get("sessionsDeleted")?,
        row.try_get("chunksDeleted")?,
        row.try_get("productAnalyticsRowsDeleted")?,
        row.try_get("failureReason")?,
    ))
}

async fn tombstoned(valkey: &ValkeyCacheBackend, project: Uuid) -> Result<Vec<String>, AnyError> {
    let mut members: Vec<String> = fred::interfaces::ClientLike::custom(
        valkey.client(),
        fred::types::CustomCommand::new_static(
            "SMEMBERS",
            fred::types::ClusterHash::FirstKey,
            false,
        ),
        vec![erased_sessions_key(&project.to_string())],
    )
    .await?;
    members.sort();
    Ok(members)
}

async fn forget(valkey: &ValkeyCacheBackend, keys: &[String]) -> TestResult {
    for key in keys {
        let _: i64 = fred::interfaces::ClientLike::custom(
            valkey.client(),
            fred::types::CustomCommand::new_static(
                "DEL",
                fred::types::ClusterHash::FirstKey,
                false,
            ),
            vec![key.clone()],
        )
        .await?;
    }
    Ok(())
}

fn of_session(project: Uuid, session: &str) -> String {
    format!("projectId = '{project}' AND sessionId = '{session}'")
}

#[tokio::test]
async fn each_request_type_erases_what_it_names_and_keeps_every_other_session() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(ERASURE_TABLES).await?);
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = erasure_deps(&pool, &ch, &valkey, &mailbox);
    let job = ProcessSessionErasureRequests::new(deps);

    let project = seed_project(&pool).await?;
    let web = seed_application(&pool, project).await?;
    let mobile = seed_application(&pool, project).await?;
    let now = Utc::now();

    // A person signed in as alice, before and after a rotation of the
    // secret: their sessions carry the key each secret made.
    let alice_key = build_user_key_with(SECRET, &project.to_string(), "alice@example.com");
    let alice_old_key =
        build_user_key_with(PREVIOUS_SECRET, &project.to_string(), "alice@example.com");
    let bob_key = build_user_key_with(SECRET, &project.to_string(), "bob@example.com");
    let mut erased_traces = Vec::new();
    erased_traces.push(
        record_session(
            &ch,
            project,
            web,
            "by-id-1",
            now - Duration::hours(1),
            "",
            "",
        )
        .await?,
    );
    erased_traces.push(
        record_session(
            &ch,
            project,
            web,
            "by-id-2",
            now - Duration::hours(1),
            "",
            "",
        )
        .await?,
    );
    erased_traces.push(
        record_session(
            &ch,
            project,
            web,
            "alice-new",
            now - Duration::hours(2),
            &alice_key,
            "alice@example.com",
        )
        .await?,
    );
    erased_traces.push(
        record_session(
            &ch,
            project,
            web,
            "alice-old",
            now - Duration::days(3),
            &alice_old_key,
            "alice@example.com",
        )
        .await?,
    );
    let bob_trace = record_session(
        &ch,
        project,
        web,
        "bob",
        now - Duration::hours(2),
        &bob_key,
        "bob@example.com",
    )
    .await?;
    erased_traces.push(
        record_session(
            &ch,
            project,
            web,
            "in-range",
            now - Duration::days(10),
            "",
            "",
        )
        .await?,
    );
    erased_traces.push(
        record_session(
            &ch,
            project,
            mobile,
            "mobile-1",
            now - Duration::hours(5),
            "",
            "",
        )
        .await?,
    );
    let kept_trace =
        record_session(&ch, project, web, "kept", now - Duration::hours(6), "", "").await?;
    // A trace "kept" shares with "by-id-1": not by-id-1's alone, so its
    // unstamped rows stay.
    let shared_trace = format!("{:032x}", Uuid::new_v4().as_u128());
    insert(
        &ch,
        "SpanItemV3",
        &[
            json!({"projectId": project.to_string(), "primaryEntityId": project.to_string(), "sessionId": "by-id-1", "traceId": shared_trace, "spanId": "a", "startTime": ch_time(now - Duration::hours(1)), "retentionDate": RETENTION_DATE}),
            json!({"projectId": project.to_string(), "primaryEntityId": project.to_string(), "sessionId": "kept", "traceId": shared_trace, "spanId": "b", "startTime": ch_time(now - Duration::hours(1)), "retentionDate": RETENTION_DATE}),
            json!({"projectId": project.to_string(), "primaryEntityId": project.to_string(), "sessionId": "", "traceId": shared_trace, "spanId": "c", "startTime": ch_time(now - Duration::hours(1)), "retentionDate": RETENTION_DATE}),
        ],
    )
    .await?;
    insert(
        &ch,
        "RumProductAnalyticsUserV1",
        &[
            json!({"projectId": project.to_string(), "rumApplicationId": web.to_string(), "personKey": format!("u:{alice_key}"), "month": "2026-01-01 00:00:00"}),
            json!({"projectId": project.to_string(), "rumApplicationId": web.to_string(), "personKey": format!("u:{alice_old_key}"), "month": "2026-01-01 00:00:00"}),
            json!({"projectId": project.to_string(), "rumApplicationId": web.to_string(), "personKey": format!("u:{bob_key}"), "month": "2026-01-01 00:00:00"}),
            json!({"projectId": project.to_string(), "rumApplicationId": mobile.to_string(), "personKey": "v:visitor", "month": "2026-01-01 00:00:00"}),
        ],
    )
    .await?;
    // A pinned recording.
    sqlx::query(
        r#"INSERT INTO "RumSessionPin" (version, "projectId", "rumApplicationId", "sessionId") VALUES (1, $1, $2, 'by-id-1')"#,
    )
    .bind(project)
    .bind(web)
    .execute(&pool)
    .await?;

    let by_id = request_erasure(
        &pool,
        project,
        None,
        "BySessionId",
        Some(" by-id-1, by-id-2 ,by-id-1"),
        None,
        None,
    )
    .await?;
    let by_user = request_erasure(
        &pool,
        project,
        None,
        "ByIdentifiedUserKey",
        Some(&alice_key),
        None,
        None,
    )
    .await?;
    let by_range = request_erasure(
        &pool,
        project,
        Some(web),
        "ByDateRange",
        None,
        Some(now - Duration::days(11)),
        Some(now - Duration::days(9)),
    )
    .await?;
    let by_app = request_erasure(
        &pool,
        project,
        Some(mobile),
        "ByRumApplication",
        Some(&mobile.to_string()),
        None,
        None,
    )
    .await?;

    let result = run_job(&job, PROCESS_SESSION_ERASURE_REQUESTS, JobDeadline::none()).await??;
    assert!(
        result.summary.contains("4 request(s): 4 completed"),
        "{}",
        result.summary
    );

    // Each request completed, and counts what it erased.
    let (status, attempts, sessions, chunks, _, reason) = request_state(&pool, by_id).await?;
    assert_eq!(
        (status.as_str(), attempts, sessions, chunks, reason),
        ("Completed", 0, 2, 4, None)
    );
    let (status, _, sessions, chunks, analytics, _) = request_state(&pool, by_user).await?;
    assert_eq!((status.as_str(), sessions, chunks), ("Completed", 2, 4));
    // Two summaries, two events and two months of alice's.
    assert_eq!(analytics, 6);
    let (status, _, sessions, _, _, _) = request_state(&pool, by_range).await?;
    assert_eq!((status.as_str(), sessions), ("Completed", 1));
    let (status, _, sessions, _, analytics, _) = request_state(&pool, by_app).await?;
    assert_eq!((status.as_str(), sessions), ("Completed", 1));
    // The application's summary, event and month.
    assert_eq!(analytics, 3);

    // Tombstoned before anything was deleted.
    assert_eq!(
        tombstoned(&valkey, project).await?,
        [
            "alice-new",
            "alice-old",
            "by-id-1",
            "by-id-2",
            "in-range",
            "mobile-1"
        ]
    );
    // The pin went with the recording.
    let pins: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "RumSessionPin" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(pins, 0);

    // Every row of every erased session goes, as the mutations run.
    for session in [
        "by-id-1",
        "by-id-2",
        "alice-new",
        "alice-old",
        "in-range",
        "mobile-1",
    ] {
        for table in [
            "RumSessionV1",
            "RumSessionChunkV1",
            "LogItemV3",
            "SpanItemV3",
            "ExceptionItemV3",
            "RumProductAnalyticsSessionV1",
            "RumProductAnalyticsEventV1",
        ] {
            wait_until_gone(&ch, table, &of_session(project, session)).await?;
        }
    }
    // The person's months, under both keys, and the application's.
    wait_until_gone(
        &ch,
        "RumProductAnalyticsUserV1",
        &format!("projectId = '{project}' AND personKey IN ('u:{alice_key}', 'u:{alice_old_key}', 'v:visitor')"),
    )
    .await?;
    // The backend telemetry of the traces those sessions alone took part in.
    for trace in &erased_traces {
        let of_trace = format!("projectId = '{project}' AND traceId = '{trace}'");
        wait_until_gone(&ch, "LogItemV3", &of_trace).await?;
        wait_until_gone(&ch, "SpanItemV3", &of_trace).await?;
    }
    // A kept session's trace is whole.
    for trace in [&bob_trace, &kept_trace] {
        let of_trace = format!("projectId = '{project}' AND traceId = '{trace}'");
        assert_eq!(count(&ch, "LogItemV3", &of_trace).await?, 1);
        assert_eq!(count(&ch, "SpanItemV3", &of_trace).await?, 2);
    }
    // ...but not of the trace "kept" shares: its unstamped span stays.
    assert_eq!(
        count(
            &ch,
            "SpanItemV3",
            &format!("projectId = '{project}' AND traceId = '{shared_trace}' AND sessionId = ''")
        )
        .await?,
        1
    );

    // Every other session is whole.
    for session in ["bob", "kept"] {
        assert_eq!(
            count(&ch, "RumSessionV1", &of_session(project, session)).await?,
            1,
            "{session}"
        );
        assert_eq!(
            count(&ch, "RumSessionChunkV1", &of_session(project, session)).await?,
            2,
            "{session}"
        );
        assert_eq!(
            count(&ch, "LogItemV3", &of_session(project, session)).await?,
            1,
            "{session}"
        );
        assert_eq!(
            count(
                &ch,
                "RumProductAnalyticsSessionV1",
                &of_session(project, session)
            )
            .await?,
            1,
            "{session}"
        );
    }
    assert_eq!(
        count(
            &ch,
            "RumProductAnalyticsUserV1",
            &format!("personKey = 'u:{bob_key}'")
        )
        .await?,
        1
    );
    // The person's keys are forgotten once their request ended.
    forget(&valkey, &[erased_sessions_key(&project.to_string())]).await?;
    let remembered: Vec<String> = fred::interfaces::ClientLike::custom(
        valkey.client(),
        fred::types::CustomCommand::new_static(
            "SMEMBERS",
            fred::types::ClusterHash::FirstKey,
            false,
        ),
        vec![erasure_user_keys_key(&by_user.to_string())],
    )
    .await?;
    assert!(remembered.is_empty(), "{remembered:?}");
    Ok(())
}

#[tokio::test]
async fn a_failing_request_is_retried_then_failed_and_its_owners_told() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["RumSessionV1"]).await?);
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let mailbox = Arc::new(Mailbox::default());
    let job = ProcessSessionErasureRequests::new(erasure_deps(&pool, &ch, &valkey, &mailbox));
    configure_email_server(&pool).await?;
    let project = seed_project(&pool).await?;
    seed_owner(&pool, project, "owner@example.com").await?;
    // A date range with no end cannot be looked up.
    let request = request_erasure(
        &pool,
        project,
        None,
        "ByDateRange",
        None,
        Some(Utc::now()),
        None,
    )
    .await?;

    for attempt in 1..MAX_ERASURE_ATTEMPTS {
        run_job(&job, PROCESS_SESSION_ERASURE_REQUESTS, JobDeadline::none()).await??;
        let (status, attempts, _, _, _, reason) = request_state(&pool, request).await?;
        assert_eq!(
            (status.as_str(), attempts, reason.as_deref()),
            (
                "Pending",
                attempt,
                Some("ByDateRange erasure request has no start or end date")
            )
        );
    }
    assert!(mailbox
        .sent
        .lock()
        .map(|sent| sent.is_empty())
        .unwrap_or(false));

    run_job(&job, PROCESS_SESSION_ERASURE_REQUESTS, JobDeadline::none()).await??;
    let (status, attempts, _, _, _, _) = request_state(&pool, request).await?;
    assert_eq!(
        (status.as_str(), attempts),
        ("Failed", MAX_ERASURE_ATTEMPTS)
    );
    let sent: Vec<EmailMessage> = mailbox
        .sent
        .lock()
        .map(|sent| sent.clone())
        .unwrap_or_default();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let told = format!("{:?}", sent[0]);
    assert!(told.contains("owner@example.com"), "{told}");
    assert!(
        told.contains("A session replay erasure request could not be completed"),
        "{told}"
    );

    // A Failed request is never taken again.
    let again = run_job(&job, PROCESS_SESSION_ERASURE_REQUESTS, JobDeadline::none()).await??;
    assert_eq!(again.records_processed, 0);

    // An unknown type is refused by name, not guessed at.
    let unknown =
        request_erasure(&pool, project, None, "VisitorId", Some("v1"), None, None).await?;
    run_job(&job, PROCESS_SESSION_ERASURE_REQUESTS, JobDeadline::none()).await??;
    let (status, _, _, _, _, reason) = request_state(&pool, unknown).await?;
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        (
            "Pending",
            Some("Unsupported erasure request type \"VisitorId\"")
        )
    );
    Ok(())
}

struct FailingErasureCache;

#[async_trait]
impl CacheBackend for FailingErasureCache {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("cache unavailable".to_string()))
    }
    async fn set(
        &self,
        _key: &str,
        _value: String,
        _ttl: std::time::Duration,
    ) -> Result<(), CacheError> {
        Err(CacheError::Backend("cache unavailable".to_string()))
    }
    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("cache unavailable".to_string()))
    }
}

#[tokio::test]
async fn without_valkey_local_cache_erases_and_failing_cache_waits() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(ERASURE_TABLES).await?);
    let project = seed_project(&pool).await?;
    let application = seed_application(&pool, project).await?;
    insert(
        &ch,
        "RumSessionV1",
        &[json!({"projectId": project.to_string(), "rumApplicationId": application.to_string(), "sessionId": "s1", "startTime": ch_time(Utc::now()), "version": 1, "retentionDate": RETENTION_DATE})],
    )
    .await?;
    let request =
        request_erasure(&pool, project, None, "BySessionId", Some("s1"), None, None).await?;

    // 1. Failing cache backend: fails closed and request waits in Pending.
    let failing_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let failing_deps =
        ExecutorDeps::new(pool.clone(), failing_service, Arc::new(FailingErasureCache))
            .with_clickhouse(ch.clone());
    let failing_job = ProcessSessionErasureRequests::new(failing_deps);
    run_job(
        &failing_job,
        PROCESS_SESSION_ERASURE_REQUESTS,
        JobDeadline::none(),
    )
    .await??;
    let (status, attempts, sessions, _, _, reason) = request_state(&pool, request).await?;
    assert_eq!(status, "Pending");
    assert_eq!(attempts, 1);
    assert_eq!(sessions, 0);
    assert!(
        reason
            .as_deref()
            .unwrap_or("")
            .contains("cache unavailable"),
        "{reason:?}"
    );
    assert_eq!(
        count(&ch, "RumSessionV1", &of_session(project, "s1")).await?,
        1
    );

    // 2. Zero-Valkey single-node install (`deps.cache` = `LocalCacheBackend`):
    //    writes tombstones to `deps.cache` and completes erasure (`A4-T4-07`).
    let local_deps = deps(&pool).with_clickhouse(ch.clone());
    let local_cache = Arc::clone(&local_deps.cache);
    let local_job = ProcessSessionErasureRequests::new(local_deps);
    run_job(
        &local_job,
        PROCESS_SESSION_ERASURE_REQUESTS,
        JobDeadline::none(),
    )
    .await??;
    let (status, _, sessions, _, _, _) = request_state(&pool, request).await?;
    assert_eq!(status, "Completed");
    assert_eq!(sessions, 1);
    assert_eq!(
        local_cache
            .get(&format!("{}:s1", erased_sessions_key(&project.to_string())))
            .await?,
        Some("1".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn erasure_rejects_missing_targets_missing_clickhouse_and_unreachable_clickhouse(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);

    // Without ClickHouse -> HandlerError::Failed.
    let no_ch = ProcessSessionErasureRequests::new(deps(&pool).with_valkey(Arc::clone(&valkey)));
    assert!(run_job(
        &no_ch,
        PROCESS_SESSION_ERASURE_REQUESTS,
        JobDeadline::none()
    )
    .await?
    .is_err());

    let project = seed_project(&pool).await?;
    let empty_user = request_erasure(
        &pool,
        project,
        None,
        "ByIdentifiedUserKey",
        Some("  "),
        None,
        None,
    )
    .await?;
    let empty_app = request_erasure(
        &pool,
        project,
        None,
        "ByRumApplication",
        Some(""),
        None,
        None,
    )
    .await?;
    let bad_ch_req = request_erasure(
        &pool,
        project,
        None,
        "BySessionId",
        Some("sess-x"),
        None,
        None,
    )
    .await?;

    let bad_ch = unreachable_clickhouse()?;
    let job = ProcessSessionErasureRequests::new(
        deps(&pool)
            .with_valkey(Arc::clone(&valkey))
            .with_clickhouse(bad_ch),
    );
    run_job(&job, PROCESS_SESSION_ERASURE_REQUESTS, JobDeadline::none()).await??;

    let (_, _, _, _, _, r1) = request_state(&pool, empty_user).await?;
    assert_eq!(
        r1.as_deref(),
        Some("ByIdentifiedUserKey erasure request has no user key")
    );
    let (_, _, _, _, _, r2) = request_state(&pool, empty_app).await?;
    assert_eq!(
        r2.as_deref(),
        Some("ByRumApplication erasure request carries no application id")
    );
    let (status3, attempts3, _, _, _, r3) = request_state(&pool, bad_ch_req).await?;
    assert_eq!((status3.as_str(), attempts3), ("Pending", 1));
    assert!(r3.is_some());

    // Invalid CLICKHOUSE_CLUSTER_NAME is refused before touching PG.
    let mut bad_env = EnvSource::new();
    bad_env.set("CLICKHOUSE_CLUSTER_NAME", "bad;cluster");
    let bad_cluster_job = ProcessSessionErasureRequests::new(
        deps(&pool)
            .with_valkey(Arc::clone(&valkey))
            .with_clickhouse(unreachable_clickhouse()?)
            .with_env(bad_env),
    );
    assert!(run_job(
        &bad_cluster_job,
        PROCESS_SESSION_ERASURE_REQUESTS,
        JobDeadline::none()
    )
    .await?
    .is_err());

    // Final attempt failure (`attempts = MAX_ERASURE_ATTEMPTS - 1`) marks request Failed and notifies project owners.
    sqlx::query(r#"UPDATE "RumSessionErasureRequest" SET "attempts" = $2 WHERE "_id" = $1"#)
        .bind(bad_ch_req)
        .bind(MAX_ERASURE_ATTEMPTS - 1)
        .execute(&pool)
        .await?;
    run_job(&job, PROCESS_SESSION_ERASURE_REQUESTS, JobDeadline::none()).await??;
    let (status_final, attempts_final, _, _, _, _) = request_state(&pool, bad_ch_req).await?;
    assert_eq!(status_final, "Failed");
    assert_eq!(attempts_final, MAX_ERASURE_ATTEMPTS);

    forget(&valkey, &[erased_sessions_key(&project.to_string())]).await?;
    Ok(())
}

/// Regression test for #16364 (`R2-T6-03`): GDPR erasure (`Rum:ProcessSessionErasureRequests`)
/// MUST delete offloaded `session-replay/{projectId}/{sessionId}/...` blobs from `ou-blob`
/// (both via explicit `with_blob_store` and auto-resolved `BLOB_STORE_LOCAL_DIR` in env),
/// including sanitized unsafe session IDs, while leaving unrelated and prefix-neighbor
/// sessions untouched.
#[tokio::test]
async fn erasure_deletes_offloaded_session_replay_blobs_and_preserves_neighbors() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(ERASURE_TABLES).await?);
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);

    let project = seed_project(&pool).await?;
    let app = seed_application(&pool, project).await?;

    // Configure a real LocalFs blob store via `BLOB_STORE_LOCAL_DIR` in env to prove
    // production env auto-resolution deletes blobs without extra wiring.
    let blob_dir = tempfile::tempdir()?;
    let local_blob = BlobStore::from_config(&BlobBackendConfig::LocalFs {
        root_dir: blob_dir.path().to_path_buf(),
    })?;
    let erased_key_0 = format!(
        "{}/tab-1/0",
        session_replay_session_blob_prefix(&project.to_string(), "sess-1")
    );
    let erased_key_1 = format!(
        "{}/tab-2/1",
        session_replay_session_blob_prefix(&project.to_string(), "sess-1")
    );
    let sanitized_erased_key = format!(
        "{}/tab-1/0",
        session_replay_session_blob_prefix(&project.to_string(), "../evil/sub")
    );
    let neighbor_key = format!(
        "{}/tab-1/0",
        session_replay_session_blob_prefix(&project.to_string(), "sess-10")
    );
    let other_key = format!(
        "{}/tab-1/0",
        session_replay_session_blob_prefix(&project.to_string(), "kept-session")
    );
    for (k, v) in [
        (&erased_key_0, b"erased-chunk-0".as_slice()),
        (&erased_key_1, b"erased-chunk-1".as_slice()),
        (&sanitized_erased_key, b"erased-unsafe".as_slice()),
        (&neighbor_key, b"neighbor-must-survive".as_slice()),
        (&other_key, b"other-must-survive".as_slice()),
    ] {
        local_blob.put(k, Bytes::copy_from_slice(v)).await?;
    }

    let now = Utc::now();
    let _ = record_session(
        &ch,
        project,
        app,
        "sess-1",
        now - Duration::hours(1),
        "",
        "",
    )
    .await?;
    let _ = record_session(
        &ch,
        project,
        app,
        "sess-10",
        now - Duration::hours(1),
        "",
        "",
    )
    .await?;

    let req_id = request_erasure(
        &pool,
        project,
        None,
        "BySessionId",
        Some("sess-1, ../evil/sub"),
        None,
        None,
    )
    .await?;

    let mut env = EnvSource::new();
    env.set(
        "BLOB_STORE_LOCAL_DIR",
        blob_dir.path().to_string_lossy().as_ref(),
    );
    let job = ProcessSessionErasureRequests::new(
        deps(&pool)
            .with_clickhouse(ch.clone())
            .with_valkey(Arc::clone(&valkey))
            .with_env(env),
    );
    let result = run_job(&job, PROCESS_SESSION_ERASURE_REQUESTS, JobDeadline::none()).await??;
    assert!(
        result.summary.contains("1 completed"),
        "unexpected summary: {}",
        result.summary
    );
    let (status, _, sessions_deleted, _, _, reason) = request_state(&pool, req_id).await?;
    assert_eq!(status, "Completed", "reason={reason:?}");
    assert_eq!(sessions_deleted, 2);

    // Every blob of the erased sessions is gone from disk.
    for deleted_key in [&erased_key_0, &erased_key_1, &sanitized_erased_key] {
        assert!(
            matches!(
                local_blob.get(deleted_key).await,
                Err(BlobError::NotFound(_))
            ),
            "expected {deleted_key} to be deleted on GDPR erasure"
        );
    }
    // Prefix-neighbor (`sess-10`) and unrelated session (`kept-session`) blobs survive.
    assert_eq!(
        local_blob.get(&neighbor_key).await?.as_ref(),
        b"neighbor-must-survive"
    );
    assert_eq!(
        local_blob.get(&other_key).await?.as_ref(),
        b"other-must-survive"
    );

    forget(&valkey, &[erased_sessions_key(&project.to_string())]).await?;
    Ok(())
}

/// Stores `spans`, sent as OTLP, as ingest does: each with its exceptions.
async fn send_spans(ch: &ClickHouseClient, project: Uuid, spans: &[Value]) -> TestResult {
    let sent = json!({ "resourceSpans": [{ "scopeSpans": [{ "spans": spans }] }] });
    let now = Utc::now();
    let context = RowMaterializeContext {
        project_id: project.to_string(),
        primary_entity_id: project.to_string(),
        primary_entity_type: "OpenTelemetry".to_string(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        resource_stamps: BTreeMap::new(),
        retention_days: 15,
        now,
    };
    let (mut rows, mut exceptions) = (Vec::new(), Vec::new());
    for resource in &decode_traces_json(sent.to_string().as_bytes())?.resource_spans {
        for span in resource.scope_spans.iter().flat_map(|scope| &scope.spans) {
            let row = span_to_row(span, None, None, &context);
            for exception in extract_exceptions_from_span(&row, None, SECRET, now, 15) {
                exceptions.push(serde_json::to_value(exception)?);
            }
            rows.push(serde_json::to_value(row)?);
        }
    }
    insert(ch, "SpanItemV3", &rows).await?;
    insert(ch, "ExceptionItemV3", &exceptions).await
}

/// A backend's span belongs to the recording that its trace state names, also when it has a
/// `session.id` of its own, as the spans of several LLM SDKs do. It goes with the recording, with
/// what was thrown in it and the rest of its trace. What that other session did elsewhere stays.
#[tokio::test]
async fn a_span_with_a_session_of_its_own_goes_with_the_recording_it_belongs_to() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(ERASURE_TABLES).await?);
    let project = seed_project(&pool).await?;
    let application = seed_application(&pool, project).await?;
    let recording = "aabbccddeeff00112233445566778899";
    let now = Utc::now();
    insert(
        &ch,
        "RumSessionV1",
        &[json!({"projectId": project.to_string(), "rumApplicationId": application.to_string(), "sessionId": recording, "startTime": ch_time(now), "version": 1, "retentionDate": RETENTION_DATE})],
    )
    .await?;

    let nanos = now.timestamp_nanos_opt().ok_or("a time")?.to_string();
    let conversation =
        json!([{ "key": "session.id", "value": { "stringValue": "conversation-42" } }]);
    let thrown = json!([{
        "name": "exception", "timeUnixNano": nanos,
        "attributes": [{ "key": "exception.type", "value": { "stringValue": "TimeoutError" } }],
    }]);
    let span = |trace: &str, id: &str, more: Value| {
        let mut span = json!({
            "traceId": trace.repeat(16), "spanId": id.repeat(8), "name": "chat", "kind": 2,
            "startTimeUnixNano": nanos, "endTimeUnixNano": nanos,
        });
        for (key, value) in more.as_object().into_iter().flatten() {
            span[key] = value.clone();
        }
        span
    };
    let of_the_page = json!([{ "key": "session.id", "value": { "stringValue": recording } }]);
    let member = format!("oneuptime=sid:{recording}");
    let answer = json!({ "traceState": member, "attributes": conversation, "events": thrown });
    let alone = json!({ "attributes": conversation, "events": thrown });
    let spans = [
        // The browser's request, the answer of the backend to it, and the query that it made.
        span("ab", "01", json!({ "attributes": of_the_page })),
        span("ab", "02", answer),
        span("ab", "03", json!({ "parentSpanId": "02".repeat(8) })),
        // A turn of the same conversation that nobody recorded.
        span("cd", "04", alone),
    ];
    send_spans(&ch, project, &spans).await?;

    let target = Some(recording);
    let request = request_erasure(&pool, project, None, "BySessionId", target, None, None).await?;
    let job = ProcessSessionErasureRequests::new(deps(&pool).with_clickhouse(ch.clone()));
    run_job(&job, PROCESS_SESSION_ERASURE_REQUESTS, JobDeadline::none()).await??;
    let (status, .., reason) = request_state(&pool, request).await?;
    assert_eq!(status, "Completed", "{reason:?}");

    let of_trace = |trace: &str| {
        format!(
            "projectId = '{project}' AND traceId = '{}'",
            trace.repeat(16)
        )
    };
    for table in ["SpanItemV3", "ExceptionItemV3"] {
        wait_until_gone(&ch, table, &of_trace("ab")).await?;
        let kept = count(&ch, table, &of_trace("cd")).await?;
        assert_eq!(kept, 1, "{table}");
    }
    Ok(())
}
