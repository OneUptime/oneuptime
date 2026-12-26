//! The ingestion key an agent registers with, against a real PostgreSQL: it is found as the ingest
//! finds one, by the row of that key and of no other, and refused in the ingest's words.

use axum::{
    body::Body,
    http::{header, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt as _;
use ou_cache::LocalCacheBackend;
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_runbook::{
    build_router, DefaultWorkerStepExecutor, PgRunbookServerState, PgRunbookStore,
    RunbookExecutionEngine, RunbookServerState, ServerSecurityConfig,
};
use ou_telemetry::auth::{
    DISABLED_INGESTION_KEY_MESSAGE, EXPIRED_INGESTION_KEY_MESSAGE, INVALID_INGESTION_TOKEN_MESSAGE,
};
use ou_telemetry::ingestion_keys::{
    PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE, PROJECT_BLOCKED_MESSAGE,
};
use ou_telemetry::{
    BillingDisabled, InMemoryKeyStore, KeyLookup, KeyLookupOutcome, KeySecrets, PgIngestionKeys,
    ProjectAdmission, SystemClock,
};
use ou_testkit::CapturedLog;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const SECRET: &str = "registration-keys-secret";
const PREVIOUS_SECRET: &str = "registration-keys-secret-before";

/// The ingestion keys on `pool`, protected with `secret` or still with `previous`, as a server
/// hands them to the routes an agent registers at.
pub(super) fn ingestion_keys(
    pool: &PgPool,
    secret: &str,
    previous: Option<&str>,
) -> Arc<dyn KeyLookup> {
    let clock = Arc::new(SystemClock);
    let admission = ProjectAdmission::new(pool.clone(), Arc::new(BillingDisabled), clock.clone());
    Arc::new(PgIngestionKeys::new(
        pool.clone(),
        KeySecrets::new(secret, previous.map(str::to_string)),
        None,
        None,
        Arc::new(admission),
        clock,
    ))
}

/// An ingestion key of `project` as the server stores one under `secret`: the id of its row, and
/// the key itself.
pub(super) async fn seed_ingestion_key(
    pool: &PgPool,
    project: Uuid,
    secret: &str,
) -> sqlx::Result<(Uuid, String)> {
    let key = Uuid::new_v4().to_string();
    let id = sqlx::query_scalar(
        r#"INSERT INTO "TelemetryIngestionKey"
             ("version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
           VALUES (1, $1, 'Agents', $2, $3, 'Server', TRUE) RETURNING "_id""#,
    )
    .bind(project)
    .bind(encrypt(&key, secret))
    .bind(legacy_hash_bare(&key, secret))
    .fetch_one(pool)
    .await?;
    Ok((id, key))
}

async fn project(pool: &PgPool) -> sqlx::Result<Uuid> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" ("version", "name", "slug") VALUES (1, 'Shop', $1)
           RETURNING "_id""#,
    )
    .bind(format!("shop-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// A server that has not seen a key yet.
fn server(pool: &PgPool) -> Router {
    let store = PgRunbookStore::new(pool.clone())
        .with_encryption_secrets(SECRET, Some(PREVIOUS_SECRET.to_string()));
    let server = PgRunbookServerState::with_store(
        Arc::new(store),
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        "registration-keys:",
        Arc::new(LocalCacheBackend::new(64)),
    );
    server
        .server_state()
        .set_ingestion_keys(ingestion_keys(pool, SECRET, Some(PREVIOUS_SECRET)));
    server.router()
}

/// Each route an agent registers at, and what the agent of `name` sends there.
fn registrations(name: &str) -> [(&'static str, Value); 3] {
    [
        (
            "/kubernetes-ai-agent-ingest/register",
            json!({ "clusterName": name }),
        ),
        (
            "/resource-ai-agent-ingest/register",
            json!({ "resourceType": "Host", "resourceIdentifier": name }),
        ),
        (
            "/runner-ingest/register-kubernetes-agent",
            json!({ "clusterName": format!("{name}-runner") }),
        ),
    ]
}

/// An agent registers with `key`: the answer, and of each statement that read the table of the
/// ingestion keys for it, how many rows came of it.
async fn register(
    server: &Router,
    route: &str,
    key: &str,
    body: &Value,
) -> TestResult<(StatusCode, Value, Vec<u64>)> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(route)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-oneuptime-token", key)
        .body(Body::from(body.to_string()))?;
    let log = CapturedLog::default();
    let listening = log.listen();
    let response = server.clone().oneshot(request).await?;
    let status = response.status();
    let answer = response.into_body().collect().await?.to_bytes();
    drop(listening);
    let mut rows = Vec::new();
    for line in log.lines() {
        if line.contains("SELECT") && line.contains("TelemetryIngestionKey") {
            let (_, returned) = line
                .split_once(" rows_returned=")
                .ok_or("a statement that does not say how many rows it returned")?;
            rows.push(returned.split(' ').next().unwrap_or_default().parse()?);
        }
    }
    Ok((status, serde_json::from_slice(&answer)?, rows))
}

#[tokio::test]
async fn a_registration_reads_the_row_of_its_key_and_of_no_other() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // What an installation holds besides: the keys of its other projects.
    for _ in 0..3 {
        let other = project(&pool).await?;
        for secret in [SECRET, PREVIOUS_SECRET] {
            seed_ingestion_key(&pool, other, secret).await?;
        }
    }
    let own = project(&pool).await?;
    let (_, key) = seed_ingestion_key(&pool, own, SECRET).await?;
    // One the server has not protected anew yet since its secret was changed.
    let (_, older) = seed_ingestion_key(&pool, own, PREVIOUS_SECRET).await?;
    for (name, key) in [
        ("current", key.clone()),
        ("older", older),
        ("capitals", key.to_uppercase()),
    ] {
        for (route, body) in registrations(name) {
            let (status, answer, rows) = register(&server(&pool), route, &key, &body).await?;
            assert_eq!(status, StatusCode::OK, "{name}, {route}: {answer}");
            assert_eq!(rows.iter().sum::<u64>(), 1, "{name}, {route}: {rows:?}");
        }
    }

    let server = server(&pool);
    for (route, body) in registrations("wrong") {
        let wrong = Uuid::new_v4().to_string();
        let (status, answer, rows) = register(&server, route, &wrong, &body).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{route}: {answer}");
        assert_eq!(answer["message"], INVALID_INGESTION_TOKEN_MESSAGE);
        assert_eq!(rows.iter().sum::<u64>(), 0, "{route}: {rows:?}");
        // The same one again a moment later: PostgreSQL is not asked.
        let (status, answer, rows) = register(&server, route, &wrong, &body).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{route}: {answer}");
        assert_eq!(rows, Vec::<u64>::new(), "{route}");
    }
    Ok(())
}

#[tokio::test]
async fn a_key_that_may_not_be_used_registers_no_agent_and_says_why() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for (change, refused, words) in [
        (
            r#"UPDATE "TelemetryIngestionKey" SET "isEnabled" = FALSE WHERE "projectId" = $1"#,
            StatusCode::UNPROCESSABLE_ENTITY,
            DISABLED_INGESTION_KEY_MESSAGE,
        ),
        (
            r#"UPDATE "TelemetryIngestionKey" SET "expiresAt" = NOW() - INTERVAL '1 minute'
               WHERE "projectId" = $1"#,
            StatusCode::UNAUTHORIZED,
            EXPIRED_INGESTION_KEY_MESSAGE,
        ),
        (
            r#"UPDATE "Project" SET "isBlocked" = TRUE WHERE "_id" = $1"#,
            StatusCode::FORBIDDEN,
            PROJECT_BLOCKED_MESSAGE,
        ),
    ] {
        let project = project(&pool).await?;
        let (_, key) = seed_ingestion_key(&pool, project, SECRET).await?;
        sqlx::query(change).bind(project).execute(&pool).await?;
        let server = server(&pool);
        for (route, body) in registrations("refused") {
            let (status, answer, _) = register(&server, route, &key, &body).await?;
            assert_eq!(status, refused, "{route}: {answer}");
            assert_eq!(answer["message"], words, "{route}");
        }
    }
    let registered: i64 = sqlx::query_scalar(
        r#"SELECT (SELECT COUNT(*) FROM "KubernetesAiAgent")
                + (SELECT COUNT(*) FROM "ResourceAiAgent")
                + (SELECT COUNT(*) FROM "Runner")"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(registered, 0);
    Ok(())
}

#[tokio::test]
async fn a_project_that_has_to_pay_first_registers_no_agent() -> TestResult {
    let key = Uuid::new_v4().to_string();
    let keys = InMemoryKeyStore::new();
    keys.insert_outcome(
        &key,
        KeyLookupOutcome::PaymentRequired(PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string()),
    );
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let state = Arc::new(RunbookServerState::new(Arc::new(engine)));
    state.set_ingestion_keys(Arc::new(keys));
    let server = build_router(state);
    for (route, body) in registrations("unpaid") {
        let (status, answer, _) = register(&server, route, &key, &body).await?;
        assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{route}: {answer}");
        assert_eq!(answer["message"], PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE);
    }
    Ok(())
}
