//! An ingestion key's requests-per-minute ceiling on the ingest routes, as
//! Node's `TelemetryIngest` holds a key to it: refused with Node's answer
//! and wait (`fixtures/node_key_rate_limit.json`, Node's middleware run with
//! ts-node, its key lookup and limiter's decisions stubbed), and counted in
//! the server's cache under the counter Node's
//! `TelemetryIngestionKeyRateLimiter` raises, so a request Node counted and
//! one Rust counts are one count, and so are a key's requests whichever way
//! they come in, with a Valkey and without one.
use crate::logged::Logged;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use fred::prelude::KeysInterface;
use http_body_util::BodyExt;
use ou_cache::testing::each_server_cache;
use ou_cache::CacheBackend;
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_ingest::auth::{
    InMemoryTelemetryKeyStore, KeyType, TelemetryKeyPolicy, TelemetryKeyStore, TelemetryState,
};
use ou_ingest::compatible;
use ou_ingest::pg_key_store::PgTelemetryKeyStore;
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use ou_telemetry::auth::{RpmDecision, RpmRateLimiter, RATE_LIMITED_INGESTION_KEY_MESSAGE};
use ou_telemetry::ingestion_keys::{
    BillingDisabled, KeySecrets, PgIngestionKeys, ProjectAdmission,
};
use ou_telemetry::key_rate_limit::{
    key_rate_counter, ValkeyRpmLimiter, KEY_RATE_TTL_SECONDS, RETRY_AFTER_JITTER_MAX_SECONDS,
};
use ou_telemetry::ttl_cache::ManualClock;
use ou_telemetry::wall_clock::{ManualWallClock, SystemWallClock, WallClock};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixture() -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(include_str!(
        "../fixtures/node_key_rate_limit.json"
    ))?)
}

/// A key of the test's own, made at run time: a UUID of `n`.
fn key_of(n: u32) -> String {
    format!("{n:08x}-0000-4000-8000-{n:012x}")
}

/// The messages the key rate limit logged at warn, in order.
fn warnings(logged: &Logged) -> Vec<String> {
    logged
        .lines()
        .iter()
        .filter(|line| line.contains("WARN"))
        .filter_map(|line| line.split_once("ou_telemetry::key_rate_limit: "))
        .map(|(_, message)| message.to_string())
        .collect()
}

struct Answer {
    status: StatusCode,
    retry_after: Option<String>,
    body: Value,
}

/// A request to the route of `surface` with key `secret`, as a client of
/// that surface sends one.
async fn send(
    app: &axum::Router,
    surface: &str,
    secret: &str,
    origin: Option<&str>,
) -> Result<Answer, Box<dyn std::error::Error>> {
    let request = match surface {
        "sentry" => Request::builder()
            .method(Method::POST)
            .uri("/telemetry/sentry/api/42/envelope")
            .header(
                "x-sentry-auth",
                format!("Sentry sentry_version=7, sentry_key={secret}, sentry_client=sentry.js/8"),
            ),
        _ => Request::builder()
            .method(Method::POST)
            .uri("/loki/api/v1/push")
            .header("x-oneuptime-token", secret)
            .header("content-type", "application/json"),
    };
    let request = match origin {
        Some(origin) => request.header("origin", origin),
        None => request,
    };
    let response = app
        .clone()
        .oneshot(request.body(Body::from(r#"{"streams":[]}"#))?)
        .await?;
    let status = response.status();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok(Answer {
        status,
        retry_after,
        body,
    })
}

/// A limiter that answers Node's decisions in turn and records what it was
/// asked to count.
#[derive(Debug, Default)]
struct NodesDecisions {
    decisions: Mutex<VecDeque<RpmDecision>>,
    consumed: Mutex<Vec<Value>>,
}

#[async_trait]
impl RpmRateLimiter for NodesDecisions {
    async fn consume(&self, ingestion_key_id: &str, limit_per_minute: u64) -> RpmDecision {
        self.consumed.lock().push(json!({
            "ingestionKeyId": ingestion_key_id,
            "limitPerMinute": limit_per_minute,
        }));
        self.decisions
            .lock()
            .pop_front()
            .unwrap_or(RpmDecision::Allowed)
    }
}

/// Node's decision as the limiter answers it.
fn decision_of(node: &Value) -> Result<RpmDecision, String> {
    match node["outcome"].as_str() {
        Some("allowed") => Ok(RpmDecision::Allowed),
        Some("rate-limited") => Ok(RpmDecision::RateLimited {
            retry_after_seconds: node["retryAfterSeconds"]
                .as_u64()
                .ok_or("retryAfterSeconds")?,
            first_in_window: node["isFirstRejectionInWindow"] == true,
        }),
        Some("counter-unavailable") => Ok(RpmDecision::CounterUnavailable),
        other => Err(format!("an outcome Node has not: {other:?}")),
    }
}

#[tokio::test]
async fn a_key_over_its_ceiling_is_refused_and_told_to_wait_as_node_answers() -> TestResult {
    let fixture = fixture()?;
    let key_id = fixture["gateKeyId"].as_str().ok_or("gateKeyId")?;
    let secret = key_of(7);
    let mut checked = 0;
    for case in fixture["gate"].as_array().ok_or("gate")? {
        let (logged, guard) = Logged::start();
        let store = Arc::new(InMemoryTelemetryKeyStore::new());
        let limiter = Arc::new(NodesDecisions::default());
        for node in case["decisions"].as_array().ok_or("decisions")? {
            limiter.decisions.lock().push_back(decision_of(node)?);
        }
        store.set_rate_limiter(limiter.clone());
        let mut key = TelemetryKeyPolicy::server(key_id, "p", &secret);
        key.requests_per_minute_limit = case["requestsPerMinuteLimit"].as_u64();
        let origin = match case["keyType"].as_str() {
            Some("Browser") => {
                key.key_type = KeyType::Browser;
                key.allowed_origins = vec!["https://shop.example.com".to_string()];
                Some("https://shop.example.com")
            }
            _ => None,
        };
        store.upsert_key(key);
        let (state, ..) = TelemetryState::in_memory();
        let app = compatible::router(TelemetryState {
            key_store: store,
            ..state
        });
        let surface = case["surface"].as_str().ok_or("surface")?;
        for node in case["answers"].as_array().ok_or("answers")? {
            let answer = send(&app, surface, &secret, origin).await?;
            if node["status"] == 429 {
                assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS, "{case}");
                assert_eq!(
                    answer.retry_after.as_deref(),
                    node["headers"]["Retry-After"].as_str()
                );
                assert_eq!(answer.body, node["body"], "{case}");
            } else {
                assert_ne!(answer.status, StatusCode::TOO_MANY_REQUESTS, "{case}");
            }
        }
        assert_eq!(
            Value::Array(limiter.consumed.lock().clone()),
            case["consumed"],
            "{case}"
        );
        let node_said: Vec<Value> = case["warned"].as_array().ok_or("warned")?.clone();
        let said: Vec<Value> = warnings(&logged).into_iter().map(Value::from).collect();
        assert_eq!(said, node_said, "{case}");
        drop(guard);
        checked += 1;
    }
    assert_eq!(checked, 6);
    Ok(())
}

#[tokio::test]
async fn an_in_memory_store_counts_its_own_keys_requests() -> TestResult {
    let store = Arc::new(InMemoryTelemetryKeyStore::new());
    let secret = key_of(8);
    let mut key = TelemetryKeyPolicy::server(Uuid::new_v4().to_string(), "p", &secret);
    key.requests_per_minute_limit = Some(1);
    assert!(format!("{key:?}").contains("requests_per_minute_limit: Some(1)"));
    store.upsert_key(key);
    let (state, ..) = TelemetryState::in_memory();
    let app = compatible::router(TelemetryState {
        key_store: store,
        ..state
    });
    let first = send(&app, "loki", &secret, None).await?;
    assert_ne!(first.status, StatusCode::TOO_MANY_REQUESTS);
    let second = send(&app, "loki", &secret, None).await?;
    assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        second.body,
        json!({ "message": RATE_LIMITED_INGESTION_KEY_MESSAGE })
    );
    Ok(())
}

/// What Node's ingestion keys are sealed and hashed under in these tests.
fn node_secret() -> String {
    concat!("key-rate-", "fixture-", "secret").to_string()
}

/// A database of the test's own, holding OneUptime's schema and a project.
struct Db {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    project_id: String,
}

async fn db() -> Result<Option<Db>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'P', $2)"#,
    )
    .bind(&project_id)
    .bind(format!("p-{project_id}"))
    .execute(&pool)
    .await?;
    Ok(Some(Db {
        _db: db,
        pool,
        project_id,
    }))
}

/// Writes a server key `secret` as Node writes one, with its own ceiling
/// `limit`; answers its id.
async fn insert_key(
    db: &Db,
    secret: &str,
    limit: Option<i32>,
) -> Result<String, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey" ("_id", "projectId", "name", "version", "secretKey", "secretKeyHash", "keyType", "isEnabled", "requestsPerMinuteLimit") VALUES ($1::uuid, $2::uuid, 'Key', 1, $3, $4, 'Server', true, $5)"#,
    )
    .bind(&id)
    .bind(&db.project_id)
    .bind(encrypt(secret, &node_secret()))
    .bind(legacy_hash_bare(&secret.to_lowercase(), &node_secret()))
    .bind(limit)
    .execute(&db.pool)
    .await?;
    Ok(id)
}

/// The key store on `pool`, as the App builds it.
fn store_on(pool: &PgPool) -> PgTelemetryKeyStore {
    let clock = ManualClock::new();
    let admission = Arc::new(ProjectAdmission::new(
        pool.clone(),
        Arc::new(BillingDisabled),
        clock.clone(),
    ));
    let keys = Arc::new(PgIngestionKeys::new(
        pool.clone(),
        KeySecrets::new(node_secret(), None),
        None,
        None,
        admission,
        clock,
    ));
    let cluster_key = Arc::new(ClusterKeyAuthorization::new(
        None,
        concat!("signing-", "fixture"),
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            InMemoryRateLimitStore::new(),
        ))),
        ClientIpResolver::new(1),
    ));
    PgTelemetryKeyStore::new(keys, None, None, cluster_key)
}

fn routes(store: PgTelemetryKeyStore) -> axum::Router {
    let (state, ..) = TelemetryState::in_memory();
    compatible::router(TelemetryState {
        key_store: Arc::new(store),
        ..state
    })
}

#[tokio::test(flavor = "current_thread")]
async fn a_key_node_wrote_is_counted_with_the_requests_node_counted() -> TestResult {
    for cache in each_server_cache().await? {
        count_with_node(cache).await?;
    }
    Ok(())
}

async fn count_with_node(cache: Arc<dyn CacheBackend>) -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let now_ms = SystemWallClock.now_ms();
    let limiter = Arc::new(ValkeyRpmLimiter::with_clock(
        Arc::clone(&cache),
        Arc::new(ManualWallClock::at(now_ms)),
    ));
    let one_a_minute = key_of(21);
    let one_id = insert_key(&db, &one_a_minute, Some(1)).await?;
    let two_a_minute = key_of(22);
    let two_id = insert_key(&db, &two_a_minute, Some(2)).await?;
    let app = routes(store_on(&db.pool).with_rate_limiter(limiter));
    let (logged, _guard) = Logged::start();

    // Node took one request with the key this minute.
    let counter = key_rate_counter(&one_id, now_ms);
    let counted_for = Duration::from_secs(KEY_RATE_TTL_SECONDS);
    cache.set(&counter, "1".to_string(), counted_for).await?;
    let refused = send(&app, "loki", &one_a_minute, None).await?;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        refused.body,
        json!({ "message": RATE_LIMITED_INGESTION_KEY_MESSAGE })
    );
    let wait: u64 = refused.retry_after.ok_or("no Retry-After")?.parse()?;
    assert!(
        (1..=60 + RETRY_AFTER_JITTER_MAX_SECONDS).contains(&wait),
        "{wait}"
    );
    assert_eq!(cache.get(&counter).await?.as_deref(), Some("2"));
    assert_eq!(
        warnings(&logged),
        vec![format!(
            "TelemetryIngest: ingestion key {one_id} exceeded its limit of 1 requests per minute"
        )]
    );
    // Refused again, and not said again.
    let again = send(&app, "loki", &one_a_minute, None).await?;
    assert_eq!(again.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(logged.with("exceeded its limit").len(), 1);

    // A counter Rust starts is one Node's script would have started.
    let taken = send(&app, "loki", &two_a_minute, None).await?;
    assert_ne!(taken.status, StatusCode::TOO_MANY_REQUESTS);
    let two_counter = key_rate_counter(&two_id, now_ms);
    assert_eq!(cache.get(&two_counter).await?.as_deref(), Some("1"));
    if let Some(valkey) = cache.as_valkey() {
        let ttl: i64 = valkey.client().ttl(&two_counter).await?;
        assert!((1..=KEY_RATE_TTL_SECONDS as i64).contains(&ttl), "{ttl}");
    }
    cache.delete(&counter).await?;
    cache.delete(&two_counter).await?;
    Ok(())
}

#[tokio::test]
async fn a_key_without_a_ceiling_of_its_own_is_not_counted_and_each_process_counts_alone(
) -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let unlimited = [
        (key_of(31), None),
        (key_of(32), Some(0)),
        (key_of(33), Some(-3)),
    ];
    for (secret, limit) in &unlimited {
        insert_key(&db, secret, *limit).await?;
    }
    let limited = key_of(34);
    insert_key(&db, &limited, Some(1)).await?;
    // Given no limiter, the store counts by itself.
    let store = store_on(&db.pool);
    let counting = store.rate_limiter();
    let app = routes(store);
    for (secret, limit) in &unlimited {
        for _ in 0..3 {
            let answer = send(&app, "loki", secret, None).await?;
            assert_ne!(answer.status, StatusCode::TOO_MANY_REQUESTS, "{limit:?}");
        }
    }
    let first = send(&app, "loki", &limited, None).await?;
    assert_ne!(first.status, StatusCode::TOO_MANY_REQUESTS);
    let second = send(&app, "loki", &limited, None).await?;
    assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(format!("{counting:?}").starts_with("InMemoryRpmLimiter "));
    Ok(())
}
