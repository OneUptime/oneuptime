//! The time a run of `SecurityEvents:EraseUsers` has decides whether a request gets on at all: a
//! run begins no stretch of the project's events with less than six minutes left
//! (`ERASURE_CHECK_ROOM_MS`), so in the five minutes the job once had nobody was ever erased
//! (#17575).

use super::{base_security_event, fresh_ch, seed_project, TestResult, TEST_SECRET};
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_crypto::encrypt;
use ou_db_ch::{format_clickhouse_datetime, ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_data_hooks::security_record_hooks::get_erasure_tokens;
use ou_domain_platform::security_user_erasure::findings::scan_findings;
use ou_domain_platform::security_user_erasure::progress::iso_millis;
use ou_domain_platform::security_user_erasure::unnaming::ErasedName;
use ou_domain_platform::security_user_erasure::{
    process_open_requests_with_options, SecurityUserErasureOptions,
};
use ou_workers::catalog::find_job_spec;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const PERSON: &str = "alice.erasure@example.com";

/// A run that has `limit`, without the waits between the steps of a request.
fn a_run_of(limit: Duration) -> SecurityUserErasureOptions {
    SecurityUserErasureOptions {
        deadline: JobDeadline::with_timeout(limit),
        suppression_settle_ms: 0,
        detection_turn_settle_ms: 0,
        retry_backoff_ms: 0,
        sync_mutations: true,
        ..SecurityUserErasureOptions::default()
    }
}

/// How far the request is, and who the project's one event says signed in.
async fn state_of(
    pool: &PgPool,
    ch: &ClickHouseClient,
    request: Uuid,
) -> TestResult<(String, String)> {
    let status =
        sqlx::query_scalar(r#"SELECT "status" FROM "SecurityUserErasureRequest" WHERE "_id" = $1"#)
            .bind(request)
            .fetch_one(pool)
            .await?;
    let events = Statement::from_sql(format!(
        "SELECT principalUser FROM {}.SecurityEventItemV1",
        ch.database()
    ));
    let events = ch
        .query_statement_json_values(&events, &QuerySettings::background())
        .await?;
    let person = events
        .first()
        .and_then(|event| event["principalUser"].as_str());
    Ok((status, person.ok_or("the event is there")?.to_string()))
}

#[tokio::test]
async fn a_request_that_stood_still_is_carried_out_in_the_time_the_job_has() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: TEST_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    );
    let cache = Arc::new(LocalCacheBackend::new(64));
    let deps =
        ExecutorDeps::new(pool.clone(), Arc::new(service), cache).with_clickhouse(ch.clone());

    let project = seed_project(&pool).await?;
    let tokens = get_erasure_tokens(&project.to_string(), PERSON, TEST_SECRET);
    let token = tokens.first().ok_or("the person's token")?.clone();
    let mut sign_in = base_security_event(project, Utc::now(), "sign-in-1");
    sign_in.insert("principalUser".to_string(), json!(PERSON));
    sign_in.insert(
        "attributes".to_string(),
        json!({ "oneuptime.principal_user_hashed_as": token }),
    );
    ch.insert_json_each_row_bytes(
        "SecurityEventItemV1",
        format!("{}\n", Value::Object(sign_in)).as_bytes(),
    )
    .await?;
    let request: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityUserErasureRequest" ("version", "projectId", "userToErase",
             "tokens", "status", "requestedAt", "createdByActorType")
           VALUES (1, $1, $2, $3, 'Pending', NOW() - INTERVAL '1 hour', 'System')
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(encrypt(PERSON, TEST_SECRET))
    .bind(json!(tokens))
    .fetch_one(&pool)
    .await?;

    // Runs of five minutes take the request up and get no further, however many there are.
    for _ in 0..3 {
        let run = a_run_of(Duration::from_secs(5 * 60));
        process_open_requests_with_options(&deps, &run).await?;
    }
    let standing = state_of(&pool, &ch, request).await?;
    assert_eq!(standing, ("InProgress".to_string(), PERSON.to_string()));

    // The runs of the job as it is carry the same request out.
    let job = find_job_spec("SecurityEvents:EraseUsers", false).ok_or("the job")?;
    let mut completed = 0;
    for _ in 0..8 {
        let run = a_run_of(Duration::from_millis(job.timeout_ms));
        completed += process_open_requests_with_options(&deps, &run)
            .await?
            .requests_completed;
        if completed > 0 {
            break;
        }
    }
    let ended = state_of(&pool, &ch, request).await?;
    assert_eq!(ended, ("Completed".to_string(), token));
    Ok(())
}

/// Covers previously unrun branches in `security_user_erasure`:
/// 1. `scan_findings` early return when `names` is empty.
/// 2. `scan_findings` stopping with `stopped_by = Some("deadline")` when the deadline has passed.
/// 3. `read_check` returning `NotClean` when `SecurityUserVaultV1` still holds a row for the
///    erased token, and `continue_findings` handling empty `names` while `!is_clean`.
#[tokio::test]
async fn scan_findings_empty_and_deadline_stop_and_vault_not_clean_check() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: TEST_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    );
    let cache = Arc::new(LocalCacheBackend::new(64));
    let deps =
        ExecutorDeps::new(pool.clone(), Arc::new(service), cache).with_clickhouse(ch.clone());

    let project = seed_project(&pool).await?;
    let tokens = get_erasure_tokens(&project.to_string(), PERSON, TEST_SECRET);
    let token = tokens.first().ok_or("the person's token")?.clone();

    // 1. Empty names -> immediate completion with zero ClickHouse queries.
    let empty_step = scan_findings(
        &ch,
        "oneuptime",
        TEST_SECRET,
        project,
        &[],
        &tokens,
        None,
        &JobDeadline::none(),
        true,
        |_| async { Ok(()) },
        |_| async { Ok(()) },
    )
    .await?;
    assert!(empty_step.is_at_end);
    assert_eq!((empty_step.changed, empty_step.unnamed), (0, 0));
    assert_eq!(empty_step.stopped_by, None);

    // 2. Expired deadline -> stops cleanly with `stopped_by == Some("deadline")` and invokes progress.
    let now = Utc::now();
    let mut finding = base_security_event(project, now, "finding-deadline-1");
    finding.insert("className".to_string(), json!("Detection Finding"));
    finding.insert("vendorName".to_string(), json!("OneUptime"));
    finding.insert("observables".to_string(), json!([PERSON]));
    ch.insert_json_each_row_bytes(
        "SecurityEventItemV1",
        format!("{}\n", Value::Object(finding)).as_bytes(),
    )
    .await?;

    let names = vec![ErasedName {
        named: PERSON.to_string(),
        hashed: token.clone(),
    }];
    let expired = JobDeadline::new(Some(now - ChronoDuration::seconds(5)));
    expired.end(DeadlineReason::Timeout("test deadline elapsed".to_string()));
    let mut progress_calls = 0usize;
    let deadline_step = scan_findings(
        &ch,
        "oneuptime",
        TEST_SECRET,
        project,
        &names,
        &tokens,
        None,
        &expired,
        true,
        |_| async { Ok(()) },
        |_| {
            progress_calls += 1;
            async { Ok(()) }
        },
    )
    .await?;
    assert!(!deadline_step.is_at_end);
    assert_eq!(deadline_step.stopped_by, Some("deadline"));
    assert_eq!(progress_calls, 1);

    // 3. Residual vault row for an InProgress request with `toldAt` set and no names left ->
    //    `read_check` detects `vault_rows > 0` (`NotClean`), and `continue_findings` leaves the
    //    request `InProgress` with `clean_since = None`.
    ch.insert_json_each_row_bytes(
        "SecurityUserVaultV1",
        format!(
            "{}\n",
            json!({
                "projectId": project.to_string(),
                "token": token,
                "userValue": PERSON,
                "firstSeenAt": format_clickhouse_datetime(now),
                "lastSeenAt": format_clickhouse_datetime(now),
            })
        )
        .as_bytes(),
    )
    .await?;

    let req_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityUserErasureRequest"
               ("version", "projectId", "tokens", "status", "progress", "requestedAt",
                "createdByActorType")
           VALUES (1, $1, $2, 'InProgress', $3, NOW() - INTERVAL '1 hour', 'System')
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(json!(tokens))
    .bind(json!({ "toldAt": iso_millis(now), "cleanSince": iso_millis(now - ChronoDuration::minutes(20)) }))
    .fetch_one(&pool)
    .await?;

    let opts = SecurityUserErasureOptions {
        now,
        deadline: JobDeadline::with_timeout(Duration::from_secs(30 * 60)),
        resubmit_after_ms: 60 * 60 * 1000,
        suppression_settle_ms: 0,
        detection_turn_settle_ms: 0,
        retry_backoff_ms: 0,
        sync_mutations: true,
        ..SecurityUserErasureOptions::default()
    };
    let summary = process_open_requests_with_options(&deps, &opts).await?;
    assert_eq!(summary.requests_completed, 0);
    let (status, progress): (String, Option<Value>) = sqlx::query_as(
        r#"SELECT "status", "progress" FROM "SecurityUserErasureRequest" WHERE "_id" = $1"#,
    )
    .bind(req_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "InProgress");
    assert_eq!(
        progress
            .as_ref()
            .and_then(|p| p.get("cleanSince"))
            .and_then(Value::as_str),
        None,
        "NotClean check must clear cleanSince: {progress:?}"
    );
    Ok(())
}
