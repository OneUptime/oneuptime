//! The ingest's keys on PostgreSQL, read as Node's ingest authentication
//! reads them: the telemetry ingestion keys (through the keys the OTLP
//! routes share), IoT device credentials, cloud stream connections and the
//! cluster key. Rows are written as Node writes them (the values below were
//! made by Node's own code); the routes give Node's answers for a missing,
//! wrong, disabled, expired and right key, for a blocked or unpaid project
//! and for a database that cannot be read; and what Node records of a key's
//! use and a device's connection is recorded.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, Duration as Span, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_cache::generations::dispatch_bump_message;
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend, PubSubBackend, ValkeyCacheBackend};
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_ingest::auth::{
    BasicJwtOidcVerifier, IngestionKeyError, KeyType, MemoryIngestBuffer, OidcClaims,
    TelemetryKeyStore, TelemetryState,
};
use ou_ingest::compatible;
use ou_ingest::pg_key_store::{
    is_service_account_email, parse_cloud_stream_key, read_cloud_stream_key_hashes,
    CloudStreamKeyHashes, PgTelemetryKeyStore, IOT_DEVICE_CREDENTIAL_GENERATION_NAMESPACE,
    LAST_CONNECTED_CACHE_NAMESPACE,
};
use ou_ingest::secondary::{
    self, MqttBroker, MqttPacket, FIREHOSE_NOT_TAKEN_MESSAGE, MQTT_CONNACK_ACCEPTED,
    MQTT_CONNACK_BAD_CREDENTIALS, MQTT_CONNACK_UNAVAILABLE, PUBSUB_NOT_TAKEN_MESSAGE,
    PUBSUB_WRONG_KEY_MESSAGE, STREAM_CONNECTION_OFF_MESSAGE, WRONG_STREAM_KEY_MESSAGE,
};
use ou_ingest::session_replay::{self, SessionReplayChunkStorage, SessionReplayState};
use ou_ingest::source_maps::{self, SourceMapState};
use ou_ingest::wire::hmac_sha256_hex;
use ou_model_hooks::resource_rules::testing::{ruled, rules_for_every_new, took};
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use ou_telemetry::auth::{
    DISABLED_INGESTION_KEY_MESSAGE, EXPIRED_INGESTION_KEY_MESSAGE, INVALID_INGESTION_TOKEN_MESSAGE,
    MISSING_INGESTION_TOKEN_MESSAGE, UNEXPLAINED_SERVER_ERROR_MESSAGE,
};
use ou_telemetry::cloud_connection_service::CLOUD_STREAM_GENERATION_NAMESPACE;
use ou_telemetry::ingestion_keys::{
    BillingDisabled, KeySecrets, PayAsYouGo, PgIngestionKeys, ProjectAdmission,
    PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE, PROJECT_BLOCKED_MESSAGE,
};
use ou_telemetry::ttl_cache::ManualClock;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Values Node's own code made, run with ts-node under ENCRYPTION_SECRET
/// [`node_secret`]: `PresentedKey.hash(key, TableColumnType.ObjectID)`,
/// `Encryption.encrypt(value)` and `SecretDigest.of(value)` of a server
/// key and of a device's secret, and `CloudStreamKeys.hash` of a stream key.
const SERVER: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const NODE_SERVER_HASH: &str = "d45a36ae857bcd1bdd59013adc2b3858def29e266a20742c390e36baa59d405c";
const NODE_SERVER_SEALED: &str =
    "U2FsdGVkX1+JDmO7SA/o/y5LQ/5Ujkz55XboGfX5wt3XDAHnOM38cmg/j8BiPpV4qBnPBz6wJpU+QvDyoGDp4g==";
const NODE_SERVER_DIGEST: &str = "feaccd25ce867dc960f61b94779548561495698b66009d74b0ce5893b8383858";
const DEVICE_SECRET: &str = "44444444-5555-4666-8777-888888888888";
const NODE_DEVICE_SEALED: &str =
    "U2FsdGVkX18pxPrpnTbLX1Rcxk5G6k71MaV8yUUfhfCNRAB1rIWQ3NLSE6MyAUrZwRcjqklwWgi1N9Yb1h7+GA==";
const NODE_DEVICE_DIGEST: &str = "0efcbda0b7050c933d256290a1016de64b8fb200f458134a7b76cf46b2a9805d";
const STREAM_CONNECTION: &str = "55555555-6666-4777-8888-999999999999";
const NODE_STREAM_HASH: &str = "7d9fdfc251e0e4d3e5cd0fe68fff9875ab57c5e31f4a6a430536a68147e9109a";

fn node_secret() -> String {
    concat!("ingest-keys-", "fixture-", "secret").to_string()
}

/// The stream key Node hashed: `oucs_<connection>_<64 hex digits>`.
fn stream_key() -> String {
    format!("oucs_{STREAM_CONNECTION}_{}", "ab".repeat(32))
}

/// A key of the test's own, made at run time: a UUID of `n`.
fn key_of(n: u32) -> String {
    format!("{n:08x}-0000-4000-8000-{n:012x}")
}

/// A database of the test's own, holding OneUptime's schema and a project.
struct Db {
    _db: TestPgDatabase,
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

/// A key row as Node writes it.
struct KeyRow {
    id: String,
    sealed: String,
    hash: String,
    key_type: &'static str,
    enabled: bool,
    expires_at: Option<DateTime<Utc>>,
    pinned: Option<&'static str>,
}

impl KeyRow {
    /// A server key `key` as Node writes one under [`node_secret`].
    fn of(key: &str) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            sealed: encrypt(key, &node_secret()),
            hash: legacy_hash_bare(&key.to_lowercase(), &node_secret()),
            key_type: "Server",
            enabled: true,
            expires_at: None,
            pinned: None,
        }
    }

    /// The row Node wrote of [`SERVER`].
    fn node_server() -> Self {
        Self {
            sealed: NODE_SERVER_SEALED.into(),
            hash: NODE_SERVER_HASH.into(),
            ..Self::of(SERVER)
        }
    }
}

async fn insert_key(pool: &PgPool, project_id: &str, row: &KeyRow) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey" ("_id", "projectId", "name", "version", "secretKey", "secretKeyHash", "keyType", "isEnabled", "expiresAt", "pinnedServiceName") VALUES ($1::uuid, $2::uuid, 'Key', 1, $3, $4, $5, $6, $7, $8)"#,
    )
    .bind(&row.id)
    .bind(project_id)
    .bind(&row.sealed)
    .bind(&row.hash)
    .bind(row.key_type)
    .bind(row.enabled)
    .bind(row.expires_at)
    .bind(row.pinned)
    .execute(pool)
    .await?;
    Ok(())
}

async fn last_used_at(pool: &PgPool, key_id: &str) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "lastUsedAt" FROM "TelemetryIngestionKey" WHERE _id = $1::uuid"#)
        .bind(key_id)
        .fetch_one(pool)
        .await
}

/// Waits, a bounded time, until `check` holds.
async fn eventually<F, Fut>(mut check: F) -> Result<bool, Box<dyn std::error::Error>>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<bool, sqlx::Error>>,
{
    for _ in 0..400 {
        if check().await? {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Ok(false)
}

/// Pay-as-you-go billing that refuses the projects it is told to.
#[derive(Debug, Default)]
struct Billing {
    unpaid: Mutex<HashSet<String>>,
}

#[async_trait]
impl PayAsYouGo for Billing {
    async fn require(&self, project_id: &str) -> Result<(), IngestionKeyError> {
        match self.unpaid.lock().contains(project_id) {
            true => Err(IngestionKeyError::PaymentRequired(
                PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.into(),
            )),
            false => Ok(()),
        }
    }
}

/// The installation's cluster key, as an installation configures it.
fn cluster_key_value() -> String {
    concat!("cluster-", "fixture-", "value").to_string()
}

fn cluster_key() -> Arc<ClusterKeyAuthorization> {
    Arc::new(ClusterKeyAuthorization::new(
        Some(cluster_key_value()),
        concat!("signing-", "fixture"),
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            InMemoryRateLimitStore::new(),
        ))),
        ClientIpResolver::new(1),
    ))
}

/// What a store is built with.
struct Setup {
    cache: Option<Arc<dyn CacheBackend>>,
    pubsub: Option<Arc<dyn PubSubBackend>>,
    billing: Arc<dyn PayAsYouGo>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            cache: None,
            pubsub: None,
            billing: Arc::new(BillingDisabled),
        }
    }
}

fn store_on(pool: &PgPool, clock: &Arc<ManualClock>, setup: Setup) -> Arc<PgTelemetryKeyStore> {
    let admission = Arc::new(ProjectAdmission::new(
        pool.clone(),
        setup.billing,
        clock.clone(),
    ));
    let keys = Arc::new(PgIngestionKeys::new(
        pool.clone(),
        KeySecrets::new(node_secret(), None),
        setup.cache.clone(),
        setup.pubsub.clone(),
        admission,
        clock.clone(),
    ));
    Arc::new(PgTelemetryKeyStore::new(
        keys,
        setup.cache,
        setup.pubsub,
        cluster_key(),
    ))
}

/// A pool whose connections are all closed: every read fails.
async fn closed(pool: &PgPool) -> PgPool {
    let closed = pool.clone();
    closed.close().await;
    closed
}

/// Every ingest router over `store`.
fn routes(store: Arc<PgTelemetryKeyStore>) -> Result<axum::Router, Box<dyn std::error::Error>> {
    Ok(routes_and_oidc(store)?.0)
}

/// The routes, and the stand-in that verifies Pub/Sub's tokens for them.
fn routes_and_oidc(
    store: Arc<PgTelemetryKeyStore>,
) -> Result<(axum::Router, Arc<BasicJwtOidcVerifier>), Box<dyn std::error::Error>> {
    let (state, _, _, _, oidc) = TelemetryState::in_memory();
    let state = TelemetryState {
        key_store: store.clone(),
        ..state
    };
    // The replay routes' own rows are not read here: their keys are.
    let (replay, ..) = SessionReplayState::in_memory(
        store.clone(),
        SessionReplayChunkStorage::new(
            BlobStore::from_config(&BlobBackendConfig::Memory)?,
            Arc::new(MemoryIngestBuffer::new()),
            false,
        ),
    );
    let maps = SourceMapState::new(store, BlobStore::from_config(&BlobBackendConfig::Memory)?);
    let app = axum::Router::new()
        .merge(secondary::router(state.clone()))
        .merge(compatible::router(state))
        .merge(session_replay::router(replay))
        .merge(source_maps::router(maps));
    Ok((app, oidc))
}

struct Answer {
    status: StatusCode,
    body: Value,
}

/// The headers a request sends, and Node's answer to it.
type KeyCase<'a> = (&'a [(&'a str, &'a str)], StatusCode, Value);

async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> Result<Answer, Box<dyn std::error::Error>> {
    let mut request = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = app.clone().oneshot(request.body(body.into())?).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    Ok(Answer { status, body })
}

#[tokio::test]
async fn a_key_node_wrote_is_the_ingests_key_by_its_secret_and_by_its_id() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let row = KeyRow::node_server();
    insert_key(&db.pool, &db.project_id, &row).await?;
    let browser = KeyRow {
        key_type: "Browser",
        ..KeyRow::of(&key_of(1))
    };
    let mobile = KeyRow {
        key_type: "Mobile",
        pinned: Some("com.example.shop"),
        expires_at: Some(Utc::now() - Span::minutes(1)),
        ..KeyRow::of(&key_of(2))
    };
    insert_key(&db.pool, &db.project_id, &browser).await?;
    insert_key(&db.pool, &db.project_id, &mobile).await?;
    let clock = ManualClock::new();
    let store = store_on(&db.pool, &clock, Setup::default());

    // By the key a request carries: the key as it was presented.
    let found = store
        .find_key_by_secret(SERVER)
        .await?
        .ok_or("the key Node wrote")?;
    assert_eq!(
        (
            found.id.as_str(),
            found.project_id.as_str(),
            found.secret_key.as_str()
        ),
        (row.id.as_str(), db.project_id.as_str(), SERVER)
    );
    assert_eq!(found.key_type, KeyType::Server);
    assert!(found.enabled && !found.expired);
    assert!(found.allowed_origins.is_empty() && found.pinned_service_name.is_none());
    assert_eq!(found.vercel_webhook_secret, None);
    let upper = store
        .find_key_by_secret(&SERVER.to_uppercase())
        .await?
        .ok_or("the key in capitals")?;
    assert_eq!(upper.id, row.id);
    assert!(store.find_key_by_secret("not-a-key").await?.is_none());
    assert!(store.find_key_by_secret(&key_of(9)).await?.is_none());

    // Each key type as Node reads it; an expired key is said to be.
    let found = store
        .find_key_by_secret(&key_of(1))
        .await?
        .ok_or("browser")?;
    assert_eq!(found.key_type, KeyType::Browser);
    let found = store
        .find_key_by_secret(&key_of(2))
        .await?
        .ok_or("mobile")?;
    assert_eq!(found.key_type, KeyType::Mobile);
    assert!(found.expired);
    assert_eq!(
        found.pinned_service_name.as_deref(),
        Some("com.example.shop")
    );

    // By its id (Fivetran names the key in the URL): with its secret, read now.
    let by_id = store
        .find_key_by_id(&row.id.to_uppercase())
        .await?
        .ok_or("the key by its id")?;
    assert_eq!(
        (by_id.id.as_str(), by_id.secret_key.as_str()),
        (row.id.as_str(), SERVER)
    );
    assert!(store.find_key_by_id("k-1").await?.is_none());

    // As it stands, while its secret is the one a session holds (MQTT).
    let current = store
        .current_key(&row.id, NODE_SERVER_DIGEST)
        .await?
        .ok_or("the key as it stands")?;
    assert_eq!(current.id, row.id);
    assert!(current.secret_key.is_empty());
    assert!(store.current_key(&row.id, &"0".repeat(64)).await?.is_none());

    // The store is shared with the OTLP routes, and prints no secret.
    assert!(store.keys().resolve(SERVER).await?.is_some());
    let printed = format!("{store:?}");
    assert!(printed.contains("PgTelemetryKeyStore"));
    assert!(!printed.contains(SERVER) && !printed.contains(&node_secret()));

    // The cluster key is the installation's.
    assert!(store.verify_cluster_key(&cluster_key_value()));
    assert!(!store.verify_cluster_key("another-value"));
    assert!(!store.verify_cluster_key(""));
    Ok(())
}

#[tokio::test]
async fn the_ingest_routes_answer_a_missing_wrong_disabled_expired_and_right_key_as_node_does(
) -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let right = KeyRow::node_server();
    let disabled = KeyRow {
        enabled: false,
        ..KeyRow::of(&key_of(3))
    };
    let expired = KeyRow {
        expires_at: Some(Utc::now() - Span::minutes(1)),
        ..KeyRow::of(&key_of(4))
    };
    for row in [&right, &disabled, &expired] {
        insert_key(&db.pool, &db.project_id, row).await?;
    }
    let clock = ManualClock::new();
    let app = routes(store_on(&db.pool, &clock, Setup::default()))?;
    let message = |text: &str| json!({ "message": text });

    let cases: [KeyCase; 6] = [
        (
            &[],
            StatusCode::UNAUTHORIZED,
            message(MISSING_INGESTION_TOKEN_MESSAGE),
        ),
        (
            &[("x-oneuptime-token", "no-such-key")],
            StatusCode::UNAUTHORIZED,
            message(INVALID_INGESTION_TOKEN_MESSAGE),
        ),
        (
            &[("x-oneuptime-token", "99999999-0000-4000-8000-000000000099")],
            StatusCode::UNAUTHORIZED,
            message(INVALID_INGESTION_TOKEN_MESSAGE),
        ),
        (
            &[("x-oneuptime-token", "00000003-0000-4000-8000-000000000003")],
            StatusCode::UNPROCESSABLE_ENTITY,
            message(DISABLED_INGESTION_KEY_MESSAGE),
        ),
        (
            &[("x-oneuptime-token", "00000004-0000-4000-8000-000000000004")],
            StatusCode::UNAUTHORIZED,
            message(EXPIRED_INGESTION_KEY_MESSAGE),
        ),
        // Node reads the first of its three headers that holds a key.
        (
            &[
                ("x-oneuptime-token", "no-such-key"),
                ("x-oneuptime-ingestion-key", SERVER),
            ],
            StatusCode::UNAUTHORIZED,
            message(INVALID_INGESTION_TOKEN_MESSAGE),
        ),
    ];
    for (headers, status, body) in cases {
        let answer = send(&app, Method::POST, "/fluentd/v1/logs", headers, "{}").await?;
        assert_eq!((answer.status, answer.body), (status, body), "{headers:?}");
    }

    // The right key, in any of Node's three headers.
    for header in [
        "x-oneuptime-token",
        "x-oneuptime-service-token",
        "x-oneuptime-ingestion-key",
    ] {
        let answer = send(
            &app,
            Method::POST,
            "/fluentd/v1/logs",
            &[(header, SERVER)],
            r#"{"message":"hello"}"#,
        )
        .await?;
        assert!(answer.status.is_success(), "{header}: {:?}", answer.status);
    }
    // The same on the OTLP-compatible and session replay routes.
    let loki = send(
        &app,
        Method::POST,
        "/loki/api/v1/push",
        &[("x-oneuptime-service-token", "no-such-key")],
        "{}",
    )
    .await?;
    assert_eq!(
        (loki.status, loki.body),
        (
            StatusCode::UNAUTHORIZED,
            message(INVALID_INGESTION_TOKEN_MESSAGE)
        )
    );
    let validate = send(
        &app,
        Method::GET,
        "/session-replay/v1/validate",
        &[("x-oneuptime-token", SERVER)],
        "",
    )
    .await?;
    assert_eq!(validate.status, StatusCode::OK);
    assert_eq!(validate.body["projectId"], db.project_id.as_str());
    Ok(())
}

#[tokio::test]
async fn a_key_is_taken_from_where_each_route_takes_it_as_node_does() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let right = KeyRow::node_server();
    insert_key(&db.pool, &db.project_id, &right).await?;
    let clock = ManualClock::new();
    let app = routes(store_on(&db.pool, &clock, Setup::default()))?;
    let bearer = format!("Bearer {SERVER}");
    let lower_bearer = format!("bearer {SERVER}");

    // OpenLineage and dbt read a Bearer token whatever the scheme's case;
    // x-oneuptime-token wins over it.
    let lineage = json!({"eventType": "COMPLETE", "eventTime": "2026-12-01T00:00:00Z", "run": {"runId": "r"}, "job": {"namespace": "n", "name": "j"}}).to_string();
    let answer = send(
        &app,
        Method::POST,
        "/openlineage/api/v1/lineage",
        &[("authorization", lower_bearer.as_str())],
        lineage.clone(),
    )
    .await?;
    assert!(answer.status.is_success(), "{:?}", answer.body);
    let answer = send(
        &app,
        Method::POST,
        "/openlineage/api/v1/lineage",
        &[
            ("authorization", bearer.as_str()),
            ("x-oneuptime-token", "no-such-key"),
        ],
        lineage,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);

    // Source maps and dSYMs read `Bearer ` only as written so, the token as sent.
    let answer = send(
        &app,
        Method::POST,
        "/source-maps/v1/upload",
        &[("authorization", lower_bearer.as_str())],
        "",
    )
    .await?;
    assert_eq!(
        (answer.status, answer.body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": MISSING_INGESTION_TOKEN_MESSAGE })
        )
    );
    let answer = send(
        &app,
        Method::POST,
        "/source-maps/v1/upload",
        &[("authorization", bearer.as_str())],
        "",
    )
    .await?;
    assert_ne!(answer.status, StatusCode::UNAUTHORIZED);
    let answer = send(
        &app,
        Method::POST,
        "/dsyms/v1/upload",
        &[("authorization", format!("Bearer  {SERVER}").as_str())],
        "",
    )
    .await?;
    assert_eq!(
        (answer.status, answer.body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": INVALID_INGESTION_TOKEN_MESSAGE })
        )
    );

    // Airbyte: the key in the URL, unless the request sends one itself.
    let airbyte = format!("/airbyte/v1/webhook/{SERVER}");
    let answer = send(&app, Method::POST, &airbyte, &[], "{}").await?;
    assert_eq!(answer.status, StatusCode::OK);
    let answer = send(
        &app,
        Method::POST,
        &airbyte,
        &[("x-oneuptime-token", "no-such-key")],
        "{}",
    )
    .await?;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);

    // Fivetran: the key the URL names signs the delivery.
    let fivetran = format!("/fivetran/v1/webhook/{}", right.id);
    let signature = hmac_sha256_hex(SERVER.as_bytes(), b"{}");
    let answer = send(
        &app,
        Method::POST,
        &fivetran,
        &[("x-fivetran-signature-256", signature.as_str())],
        "{}",
    )
    .await?;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.body);
    let answer = send(
        &app,
        Method::POST,
        &format!("/fivetran/v1/webhook/{}", Uuid::new_v4()),
        &[("x-fivetran-signature-256", signature.as_str())],
        "{}",
    )
    .await?;
    assert_eq!(answer.status, StatusCode::FORBIDDEN);

    // Pyroscope: Node's three headers, else its Authorization header: a
    // Bearer token, or of Basic credentials the part that is a UUID.
    let basic = format!("Basic {}", base64_of(&format!("tenant:{SERVER}")));
    let basic_key_only = format!("Basic {}", base64_of(SERVER));
    let answer = send(
        &app,
        Method::POST,
        "/pyroscope/ingest?name=svc&format=folded",
        &[("authorization", format!("Token {SERVER}").as_str())],
        "a;b 1\n",
    )
    .await?;
    assert_eq!(
        (answer.status, answer.body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": MISSING_INGESTION_TOKEN_MESSAGE })
        )
    );
    for authorization in [bearer.as_str(), basic.as_str(), basic_key_only.as_str()] {
        let answer = send(
            &app,
            Method::POST,
            "/pyroscope/ingest?name=svc&format=folded",
            &[("authorization", authorization)],
            "a;b 1\n",
        )
        .await?;
        assert!(
            answer.status.is_success(),
            "{authorization}: {:?}",
            answer.body
        );
    }
    Ok(())
}

fn base64_of(text: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(text)
}

#[tokio::test]
async fn what_the_key_lookup_throws_is_answered_as_nodes_error_handler_answers_it() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let right = KeyRow::node_server();
    insert_key(&db.pool, &db.project_id, &right).await?;
    let clock = ManualClock::new();
    let billing = Arc::new(Billing::default());
    let store = store_on(
        &db.pool,
        &clock,
        Setup {
            billing: billing.clone(),
            ..Setup::default()
        },
    );
    let app = routes(store.clone())?;
    let key = [("x-oneuptime-token", SERVER)];

    // An unpaid project: 402, in Node's error handler's field.
    billing.unpaid.lock().insert(db.project_id.clone());
    let answer = send(&app, Method::POST, "/fluentd/v1/logs", &key, "{}").await?;
    assert_eq!(
        (answer.status, answer.body),
        (
            StatusCode::PAYMENT_REQUIRED,
            json!({ "error": PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE })
        )
    );
    assert_eq!(
        store.admit_project(&db.project_id).await,
        Err(IngestionKeyError::PaymentRequired(
            PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.into()
        ))
    );
    billing.unpaid.lock().clear();
    assert_eq!(store.admit_project(&db.project_id).await, Ok(()));

    // A blocked project: 403.
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE _id = $1::uuid"#)
        .bind(&db.project_id)
        .execute(&db.pool)
        .await?;
    clock.advance(Duration::from_millis(60_001));
    for (method, uri) in [
        (Method::POST, "/fluentd/v1/logs"),
        (Method::GET, "/session-replay/v1/validate"),
        (Method::POST, "/source-maps/v1/upload"),
        (Method::POST, "/prometheus/api/v1/write"),
    ] {
        let answer = send(&app, method, uri, &key, "{}").await?;
        assert_eq!(
            (answer.status, answer.body),
            (
                StatusCode::FORBIDDEN,
                json!({ "error": PROJECT_BLOCKED_MESSAGE })
            ),
            "{uri}"
        );
    }

    // A database that cannot be read: 500, its cause kept out of the answer.
    let unreadable = routes(store_on(&closed(&db.pool).await, &clock, Setup::default()))?;
    let unexplained = json!({ "error": UNEXPLAINED_SERVER_ERROR_MESSAGE });
    for (method, uri) in [
        (Method::POST, "/fluentd/v1/logs".to_string()),
        (Method::GET, "/session-replay/v1/validate".to_string()),
        (Method::POST, "/session-replay/v1/chunk".to_string()),
        (Method::POST, "/source-maps/v1/upload".to_string()),
        (Method::POST, "/loki/api/v1/push".to_string()),
        (Method::POST, format!("/fivetran/v1/webhook/{}", right.id)),
    ] {
        let answer = send(&unreadable, method, &uri, &key, "{}").await?;
        assert_eq!(
            (answer.status, &answer.body),
            (StatusCode::INTERNAL_SERVER_ERROR, &unexplained),
            "{uri}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_keys_use_is_stamped_once_its_request_is_taken() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let taken = KeyRow::node_server();
    let refused = KeyRow::of(&key_of(5));
    insert_key(&db.pool, &db.project_id, &taken).await?;
    insert_key(&db.pool, &db.project_id, &refused).await?;
    let clock = ManualClock::new();
    let app = routes(store_on(&db.pool, &clock, Setup::default()))?;

    // A request refused past the key check is no use of the key.
    let answer = send(
        &app,
        Method::POST,
        "/fluentd/v1/logs",
        &[
            ("x-oneuptime-token", "00000005-0000-4000-8000-000000000005"),
            ("content-type", "application/msgpack"),
        ],
        "x",
    )
    .await?;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);

    // A request taken is, recorded after it is answered.
    let answer = send(
        &app,
        Method::POST,
        "/fluentd/v1/logs",
        &[("x-oneuptime-token", SERVER)],
        r#"{"message":"hello"}"#,
    )
    .await?;
    assert!(answer.status.is_success());
    let pool = db.pool.clone();
    let id = taken.id.clone();
    assert!(
        eventually(|| {
            let (pool, id) = (pool.clone(), id.clone());
            async move { Ok(last_used_at(&pool, &id).await?.is_some()) }
        })
        .await?
    );
    assert_eq!(last_used_at(&db.pool, &refused.id).await?, None);
    Ok(())
}

/// A fleet and a device's credential in it, as Node registers them: the
/// device's secret encrypted under [`node_secret`].
struct Device {
    fleet_id: String,
    credential_id: String,
}

async fn register_device(
    pool: &PgPool,
    project_id: &str,
    sealed_secret: &str,
) -> Result<Device, sqlx::Error> {
    let fleet_id = Uuid::new_v4().to_string();
    // A project's fleets each have a name of their own.
    let fleets: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "IoTFleet""#)
        .fetch_one(pool)
        .await?;
    let name = match fleets {
        0 => "Sensors".to_string(),
        n => format!("Sensors {n}"),
    };
    sqlx::query(
        r#"INSERT INTO "IoTFleet" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, $3, $4)"#,
    )
    .bind(&fleet_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("sensors-{fleet_id}"))
    .execute(pool)
    .await?;
    let credential_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "IoTDeviceCredential" ("_id", "version", "projectId", "iotFleetId", "externalId", "secretKey") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'therm-1', $4)"#,
    )
    .bind(&credential_id)
    .bind(project_id)
    .bind(&fleet_id)
    .bind(sealed_secret)
    .execute(pool)
    .await?;
    Ok(Device {
        fleet_id,
        credential_id,
    })
}

async fn set_device(pool: &PgPool, sql: &str, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_device_node_registered_is_found_by_its_credential_and_kept_as_node_keeps_it(
) -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let device = register_device(&db.pool, &db.project_id, NODE_DEVICE_SEALED).await?;
    let clock = ManualClock::new();
    let store = store_on(&db.pool, &clock, Setup::default());

    let found = store
        .find_iot_device(&device.credential_id.to_uppercase())
        .await?
        .ok_or("the device Node registered")?;
    assert_eq!(found.credential_id, device.credential_id);
    assert_eq!(found.project_id, db.project_id);
    assert_eq!(found.fleet_name, "Sensors");
    assert_eq!(found.external_id, "therm-1");
    assert_eq!(found.secret_digest, NODE_DEVICE_DIGEST);
    assert!(found.enabled);
    assert!(store.find_iot_device("not-a-credential").await?.is_none());

    // Kept a minute: a credential switched off is still found until then...
    set_device(
        &db.pool,
        r#"UPDATE "IoTDeviceCredential" SET "isEnabled" = false WHERE _id = $1::uuid"#,
        &device.credential_id,
    )
    .await?;
    assert!(store
        .find_iot_device(&device.credential_id)
        .await?
        .is_some());
    clock.advance(Duration::from_millis(60_001));
    // ...and one there is none of, ten seconds.
    assert!(store
        .find_iot_device(&device.credential_id)
        .await?
        .is_none());
    set_device(
        &db.pool,
        r#"UPDATE "IoTDeviceCredential" SET "isEnabled" = true WHERE _id = $1::uuid"#,
        &device.credential_id,
    )
    .await?;
    assert!(store
        .find_iot_device(&device.credential_id)
        .await?
        .is_none());
    clock.advance(Duration::from_millis(10_001));
    assert!(store
        .find_iot_device(&device.credential_id)
        .await?
        .is_some());

    // A change this process makes is seen at once.
    set_device(
        &db.pool,
        r#"UPDATE "IoTFleet" SET "deletedAt" = now() WHERE _id = $1::uuid"#,
        &device.fleet_id,
    )
    .await?;
    store
        .forget_iot_devices(&[device.credential_id.to_uppercase()])
        .await;
    assert!(store
        .find_iot_device(&device.credential_id)
        .await?
        .is_none());

    // What Node does not count as a credential: no fleet, no secret, deleted.
    let other = register_device(&db.pool, &db.project_id, "").await?;
    assert!(store.find_iot_device(&other.credential_id).await?.is_none());
    let unreadable = register_device(&db.pool, &db.project_id, "U2FsdGVkX1+not-sealed").await?;
    assert!(store
        .find_iot_device(&unreadable.credential_id)
        .await?
        .is_none());
    let deleted = register_device(&db.pool, &db.project_id, NODE_DEVICE_SEALED).await?;
    set_device(
        &db.pool,
        r#"UPDATE "IoTDeviceCredential" SET "deletedAt" = now() WHERE _id = $1::uuid"#,
        &deleted.credential_id,
    )
    .await?;
    assert!(store
        .find_iot_device(&deleted.credential_id)
        .await?
        .is_none());

    // A database that cannot be read says so.
    let unreadable = store_on(&closed(&db.pool).await, &clock, Setup::default());
    assert!(matches!(
        unreadable.find_iot_device(&device.credential_id).await,
        Err(IngestionKeyError::Unavailable(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_change_node_makes_to_a_device_is_seen_through_its_generation_on_valkey() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let Some(db) = db().await? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let device = register_device(&db.pool, &db.project_id, NODE_DEVICE_SEALED).await?;
    let clock = ManualClock::new();
    let store = store_on(
        &db.pool,
        &clock,
        Setup {
            cache: Some(valkey.clone()),
            ..Setup::default()
        },
    );
    assert!(store
        .find_iot_device(&device.credential_id)
        .await?
        .is_some());
    set_device(
        &db.pool,
        r#"UPDATE "IoTDeviceCredential" SET "isEnabled" = false WHERE _id = $1::uuid"#,
        &device.credential_id,
    )
    .await?;
    assert!(store
        .find_iot_device(&device.credential_id)
        .await?
        .is_some());
    // Node's service starts a new generation of the credential.
    let shared_key = format!(
        "{IOT_DEVICE_CREDENTIAL_GENERATION_NAMESPACE}-{}",
        device.credential_id
    );
    valkey
        .set(
            &shared_key,
            "mknode-0123456789ab".into(),
            Duration::from_secs(60),
        )
        .await?;
    clock.advance(Duration::from_millis(1_001));
    assert!(store
        .find_iot_device(&device.credential_id)
        .await?
        .is_none());
    valkey.delete(&shared_key).await?;
    Ok(())
}

#[tokio::test]
async fn r3_t9_04_iot_device_generation_pubsub_bump_invalidates_immediately_without_ttl_wait(
) -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let mut sub_rx = cache
        .subscribe(ou_cache::generations::CACHE_GENERATIONS_CHANNEL)
        .await?;
    let sub_task = tokio::spawn(async move {
        while let Some(msg) = sub_rx.recv().await {
            ou_cache::generations::dispatch_bump_message(&msg);
        }
    });
    let device = register_device(&db.pool, &db.project_id, NODE_DEVICE_SEALED).await?;
    let clock = ManualClock::new();
    let store = store_on(
        &db.pool,
        &clock,
        Setup {
            cache: Some(cache.clone()),
            pubsub: Some(cache.clone()),
            ..Setup::default()
        },
    );
    // Warm the 60-second positive cache.
    assert!(store
        .find_iot_device(&device.credential_id)
        .await?
        .is_some());

    // Disable the device in Postgres (cache still holds the enabled row until generation bumps).
    set_device(
        &db.pool,
        r#"UPDATE "IoTDeviceCredential" SET "isEnabled" = false WHERE _id = $1::uuid"#,
        &device.credential_id,
    )
    .await?;
    assert!(store
        .find_iot_device(&device.credential_id)
        .await?
        .is_some());

    // Simulate the exact cache write + Pub/Sub bump emitted by `IoTDeviceCredentialHooks`.
    let cred_lower = device.credential_id.to_ascii_lowercase();
    let shared_key = format!("{IOT_DEVICE_CREDENTIAL_GENERATION_NAMESPACE}-{cred_lower}");
    let token = "r3t904-revoked-token";
    cache
        .set(&shared_key, token.to_string(), Duration::from_secs(60))
        .await?;
    cache
        .publish(
            ou_cache::generations::CACHE_GENERATIONS_CHANNEL,
            serde_json::json!([
                IOT_DEVICE_CREDENTIAL_GENERATION_NAMESPACE,
                cred_lower,
                token
            ])
            .to_string(),
        )
        .await?;

    // Yield briefly for the Pub/Sub subscriber task to dispatch the remote bump —
    // NO clock advance required (invalidates immediately without waiting for TTL)!
    let mut invalidated = false;
    for _ in 0..40 {
        if store
            .find_iot_device(&device.credential_id)
            .await?
            .is_none()
        {
            invalidated = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    sub_task.abort();
    assert!(
        invalidated,
        "disabled IoTDeviceCredential must be invalidated immediately upon Pub/Sub generation bump"
    );
    Ok(())
}

/// Valkey that fails the reads or the writes it is told to.
struct FlakyValkey {
    kept: LocalCacheBackend,
    fail_reads: AtomicBool,
    fail_writes: AtomicBool,
}

impl FlakyValkey {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            kept: LocalCacheBackend::new(100),
            fail_reads: AtomicBool::new(false),
            fail_writes: AtomicBool::new(false),
        })
    }
}

#[async_trait]
impl CacheBackend for FlakyValkey {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        if self.fail_reads.load(Ordering::SeqCst) {
            return Err(CacheError::Backend("Valkey is down".into()));
        }
        self.kept.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        if self.fail_writes.load(Ordering::SeqCst) {
            return Err(CacheError::Backend("Valkey is down".into()));
        }
        self.kept.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.kept.delete(key).await
    }
}

async fn last_connected_at(
    pool: &PgPool,
    credential_id: &str,
) -> Result<(Option<DateTime<Utc>>, DateTime<Utc>), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "lastConnectedAt", "updatedAt" FROM "IoTDeviceCredential" WHERE _id = $1::uuid"#,
    )
    .bind(credential_id)
    .fetch_one(pool)
    .await
}

async fn reset_connected(pool: &PgPool, credential_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "IoTDeviceCredential" SET "lastConnectedAt" = NULL, "updatedAt" = '2026-01-01T00:00:00Z' WHERE _id = $1::uuid"#,
    )
    .bind(credential_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_devices_connection_is_recorded_at_most_once_a_minute_as_node_records_it() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let device = register_device(&db.pool, &db.project_id, NODE_DEVICE_SEALED).await?;
    let id = device.credential_id.as_str();
    let valkey = FlakyValkey::new();
    let clock = ManualClock::new();
    let store = store_on(
        &db.pool,
        &clock,
        Setup {
            cache: Some(valkey.clone()),
            ..Setup::default()
        },
    );
    let throttle = format!("{LAST_CONNECTED_CACHE_NAMESPACE}-{id}");
    let before = Utc
        .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
        .single()
        .ok_or("a time")?;

    // Recorded, with the row's updatedAt, and the minute's throttle kept on Valkey.
    reset_connected(&db.pool, id).await?;
    store.mark_device_connected(id).await;
    let (connected, updated) = last_connected_at(&db.pool, id).await?;
    assert!(connected.is_some());
    assert!(updated > before);
    assert_eq!(valkey.kept.get(&throttle).await?.as_deref(), Some("1"));

    // Within the minute, not again.
    reset_connected(&db.pool, id).await?;
    store.mark_device_connected(id).await;
    assert_eq!(last_connected_at(&db.pool, id).await?, (None, before));

    // Valkey down: recorded all the same (Node fails open).
    valkey.fail_reads.store(true, Ordering::SeqCst);
    valkey.fail_writes.store(true, Ordering::SeqCst);
    store.mark_device_connected(id).await;
    assert!(last_connected_at(&db.pool, id).await?.0.is_some());

    // Without Valkey, every connection is recorded; a failed write is only logged.
    let without = store_on(&db.pool, &clock, Setup::default());
    reset_connected(&db.pool, id).await?;
    without.mark_device_connected(id).await;
    assert!(last_connected_at(&db.pool, id).await?.0.is_some());
    store_on(&closed(&db.pool).await, &clock, Setup::default())
        .mark_device_connected(id)
        .await;
    Ok(())
}

/// One MQTT client connected to `broker`, through memory.
struct MqttClient {
    stream: DuplexStream,
    session: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl MqttClient {
    fn connect_to(broker: &Arc<MqttBroker>) -> Self {
        let (stream, server) = tokio::io::duplex(64 * 1024);
        let broker = Arc::clone(broker);
        let session = tokio::spawn(async move { broker.handle_stream(server).await });
        Self { stream, session }
    }

    async fn send(&mut self, packet: &MqttPacket) -> Result<(), Box<dyn std::error::Error>> {
        self.stream.write_all(&packet.encode()).await?;
        Ok(())
    }

    /// The next packet the broker sends, or `None` once it closed the connection.
    async fn next(&mut self) -> Result<Option<MqttPacket>, Box<dyn std::error::Error>> {
        let mut read = Vec::new();
        loop {
            if let Ok((packet, _)) = MqttPacket::decode(&read) {
                return Ok(Some(packet));
            }
            let mut buf = [0u8; 256];
            let n =
                tokio::time::timeout(Duration::from_secs(30), self.stream.read(&mut buf)).await??;
            if n == 0 {
                return Ok(None);
            }
            read.extend_from_slice(&buf[..n]);
        }
    }

    /// The CONNACK return code for a CONNECT with `username` and `password`.
    async fn connack(
        &mut self,
        username: Option<&str>,
        password: Option<&str>,
    ) -> Result<u8, Box<dyn std::error::Error>> {
        self.send(&MqttPacket::Connect {
            client_id: "client".to_string(),
            username: username.map(ToString::to_string),
            password: password.map(|p| p.as_bytes().to_vec()),
            will: None,
            keep_alive: 30,
        })
        .await?;
        match self.next().await? {
            Some(MqttPacket::ConnAck { return_code, .. }) => Ok(return_code),
            other => Err(format!("no CONNACK: {other:?}").into()),
        }
    }

    async fn close(self) -> TestResult {
        drop(self.stream);
        let _ = tokio::time::timeout(Duration::from_secs(30), self.session).await??;
        Ok(())
    }
}

async fn connack_for(
    broker: &Arc<MqttBroker>,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<u8, Box<dyn std::error::Error>> {
    let mut client = MqttClient::connect_to(broker);
    let code = client.connack(username, password).await?;
    client.close().await?;
    Ok(code)
}

#[tokio::test]
async fn an_mqtt_client_connects_with_a_device_credential_or_a_server_key_as_on_node() -> TestResult
{
    let Some(db) = db().await? else {
        return Ok(());
    };
    let device = register_device(&db.pool, &db.project_id, NODE_DEVICE_SEALED).await?;
    let server = KeyRow::node_server();
    let browser = KeyRow {
        key_type: "Browser",
        ..KeyRow::of(&key_of(6))
    };
    insert_key(&db.pool, &db.project_id, &server).await?;
    insert_key(&db.pool, &db.project_id, &browser).await?;
    let clock = ManualClock::new();
    let store = store_on(&db.pool, &clock, Setup::default());
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let broker = Arc::new(MqttBroker::new(store.clone(), buffer.clone(), 8));

    // A device: its credential's id and secret; its connection is recorded.
    let id = device.credential_id.as_str();
    assert_eq!(
        connack_for(&broker, Some(id), Some(DEVICE_SECRET)).await?,
        MQTT_CONNACK_ACCEPTED
    );
    let pool = db.pool.clone();
    let credential = device.credential_id.clone();
    assert!(
        eventually(|| {
            let (pool, credential) = (pool.clone(), credential.clone());
            async move { Ok(last_connected_at(&pool, &credential).await?.0.is_some()) }
        })
        .await?
    );
    // A wrong secret, or one that is not a UUID, is refused.
    for password in ["99999999-0000-4000-8000-000000000099", "secret"] {
        assert_eq!(
            connack_for(&broker, Some(id), Some(password)).await?,
            MQTT_CONNACK_BAD_CREDENTIALS
        );
    }

    // A server key, as the password or as the user name.
    assert_eq!(
        connack_for(&broker, Some("gateway"), Some(SERVER)).await?,
        MQTT_CONNACK_ACCEPTED
    );
    assert_eq!(
        connack_for(&broker, Some(SERVER), None).await?,
        MQTT_CONNACK_ACCEPTED
    );
    // A browser key: MQTT is not a page's.
    assert_eq!(
        connack_for(&broker, None, Some("00000006-0000-4000-8000-000000000006")).await?,
        MQTT_CONNACK_BAD_CREDENTIALS
    );

    // A key switched off while its secret is still known here: its row,
    // read again every five seconds, refuses it (`getCurrentPolicyById`).
    clock.advance(Duration::from_millis(1_001));
    assert_eq!(
        connack_for(&broker, None, Some(SERVER)).await?,
        MQTT_CONNACK_ACCEPTED
    );
    let switch = |on: bool| {
        sqlx::query(r#"UPDATE "TelemetryIngestionKey" SET "isEnabled" = $2 WHERE _id = $1::uuid"#)
            .bind(server.id.clone())
            .bind(on)
    };
    switch(false).execute(&db.pool).await?;
    clock.advance(Duration::from_millis(5_001));
    assert_eq!(
        connack_for(&broker, None, Some(SERVER)).await?,
        MQTT_CONNACK_BAD_CREDENTIALS
    );
    switch(true).execute(&db.pool).await?;

    // A blocked project: refused as bad credentials, as Node refuses it.
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE _id = $1::uuid"#)
        .bind(&db.project_id)
        .execute(&db.pool)
        .await?;
    clock.advance(Duration::from_millis(60_001));
    assert_eq!(
        connack_for(&broker, None, Some(SERVER)).await?,
        MQTT_CONNACK_BAD_CREDENTIALS
    );
    assert_eq!(
        connack_for(&broker, Some(id), Some(DEVICE_SECRET)).await?,
        MQTT_CONNACK_BAD_CREDENTIALS
    );

    // A database that cannot be read: the server is unavailable.
    let unreadable = Arc::new(MqttBroker::new(
        store_on(&closed(&db.pool).await, &clock, Setup::default()),
        buffer,
        8,
    ));
    assert_eq!(
        connack_for(&unreadable, None, Some(SERVER)).await?,
        MQTT_CONNACK_UNAVAILABLE
    );
    Ok(())
}

#[tokio::test]
async fn an_mqtt_publish_with_a_key_is_a_use_of_it_until_the_key_is_switched_off() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let server = KeyRow::node_server();
    insert_key(&db.pool, &db.project_id, &server).await?;
    let clock = ManualClock::new();
    let store = store_on(&db.pool, &clock, Setup::default());
    let broker = Arc::new(MqttBroker::new(
        store.clone(),
        Arc::new(MemoryIngestBuffer::new()),
        8,
    ));
    let mut client = MqttClient::connect_to(&broker);
    assert_eq!(
        client.connack(None, Some(SERVER)).await?,
        MQTT_CONNACK_ACCEPTED
    );
    let publish = MqttPacket::Publish {
        topic: "oneuptime/sensors/gw-1/telemetry".to_string(),
        qos: 1,
        packet_id: Some(7),
        payload: br#"{"temp_c":23.5}"#.to_vec(),
    };
    client.send(&publish).await?;
    assert_eq!(
        client.next().await?,
        Some(MqttPacket::PubAck { packet_id: 7 })
    );
    let pool = db.pool.clone();
    let id = server.id.clone();
    assert!(
        eventually(|| {
            let (pool, id) = (pool.clone(), id.clone());
            async move { Ok(last_used_at(&pool, &id).await?.is_some()) }
        })
        .await?
    );

    // Switched off, and the change made here: the session is closed.
    sqlx::query(r#"UPDATE "TelemetryIngestionKey" SET "isEnabled" = false WHERE _id = $1::uuid"#)
        .bind(&server.id)
        .execute(&db.pool)
        .await?;
    store
        .keys()
        .forget_keys(std::slice::from_ref(&server.id))
        .await;
    client.send(&publish).await?;
    assert_eq!(client.next().await?, None);
    client.close().await
}

/// A cloud connection as Node keeps one, with its stream keys' hashes.
async fn add_connection(
    pool: &PgPool,
    project_id: &str,
    id: &str,
    provider: &str,
    hashes: &Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "streamKeyHashes") VALUES ($1::uuid, 1, $2::uuid, $3, $4, '', $5)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("c-{id}"))
    .bind(provider)
    .bind(hashes)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_cloud_streams_service_is_made_once_described_and_told_on_its_feed_as_node_made_it(
) -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    add_connection(
        &db.pool,
        &db.project_id,
        STREAM_CONNECTION,
        "aws",
        &json!({}),
    )
    .await?;
    let clock = ManualClock::new();
    let store = store_on(&db.pool, &clock, Setup::default());
    let name = format!("c-{STREAM_CONNECTION}");

    assert_eq!(
        store.ensure_cloud_stream_service(STREAM_CONNECTION).await?,
        Some(name.clone())
    );
    let (service_id, description): (String, Option<String>) = sqlx::query_as(
        r#"SELECT s._id::text, s.description FROM "Service" s JOIN "CloudConnection" c ON c."serviceId" = s._id WHERE c._id = $1::uuid"#,
    )
    .bind(STREAM_CONNECTION)
    .fetch_one(&db.pool)
    .await?;
    // Described as `CloudConnectionService.ensureTelemetryService` described it.
    assert_eq!(
        description,
        Some(format!(
            "The metrics the cloud connection \"{name}\" reads."
        ))
    );
    // Its feed says how it came, as Node's `ServiceService` wrote it.
    let feed = || async {
        sqlx::query_as::<_, (String, String)>(
            r#"SELECT "serviceFeedEventType", "feedInfoInMarkdown" FROM "ServiceFeed" WHERE "serviceId" = $1::uuid"#,
        )
        .bind(&service_id)
        .fetch_all(&db.pool)
        .await
    };
    let told = feed().await?;
    let first = told
        .first()
        .map(|(kind, line)| (kind.as_str(), line.as_str()));
    assert!(
        told.len() == 1
            && first.is_some_and(|(kind, line)| kind == "ServiceCreated"
                && line.starts_with(&format!("🤖 [Service {name}]("))
                && line.ends_with(&format!("/service/{service_id}) was created automatically by OneUptime the first time telemetry for it arrived."))),
        "{told:?}"
    );

    // Found again: no second service, and no second line.
    assert_eq!(
        store.ensure_cloud_stream_service(STREAM_CONNECTION).await?,
        Some(name)
    );
    let services: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Service" WHERE "projectId" = $1::uuid"#)
            .bind(&db.project_id)
            .fetch_one(&db.pool)
            .await?;
    assert_eq!(services, 1);
    assert_eq!(feed().await?.len(), 1);
    Ok(())
}

/// A person calls the service otherwise: what the cloud streams is still filed under it.
#[tokio::test]
async fn a_cloud_streams_service_keeps_its_telemetry_when_it_is_renamed() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let hashes = json!({
        "current": {"hash": NODE_STREAM_HASH, "createdAt": "2026-12-01T00:00:00.000Z"}
    });
    add_connection(&db.pool, &db.project_id, STREAM_CONNECTION, "aws", &hashes).await?;
    let clock = ManualClock::new();
    let store = store_on(&db.pool, &clock, Setup::default());
    let named = store.ensure_cloud_stream_service(STREAM_CONNECTION).await?;
    assert_eq!(named, Some(format!("c-{STREAM_CONNECTION}")));
    sqlx::query(r#"UPDATE "Service" SET name = 'Production' WHERE "projectId" = $1::uuid"#)
        .bind(&db.project_id)
        .execute(&db.pool)
        .await?;

    // Read with the connection's service, and with the key of its stream.
    let store = store_on(&db.pool, &clock, Setup::default());
    let read = store.ensure_cloud_stream_service(STREAM_CONNECTION).await?;
    assert_eq!(read, named);
    let found = store.find_cloud_stream("aws", &stream_key()).await?;
    assert!(found.is_some());
    let kept = store.ensure_cloud_stream_service(STREAM_CONNECTION).await?;
    assert_eq!(kept, named);
    Ok(())
}

/// The service a cloud connection's streams are filed under, made by ingest, takes its
/// project's label and owner rules, as `ServiceService.onCreateSuccess` applied them.
#[tokio::test]
async fn a_cloud_streams_service_takes_its_projects_rules() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let rules = rules_for_every_new(&db.pool, &db.project_id, "Service").await?;
    add_connection(
        &db.pool,
        &db.project_id,
        STREAM_CONNECTION,
        "aws",
        &json!({}),
    )
    .await?;
    let clock = ManualClock::new();
    let store = store_on(&db.pool, &clock, Setup::default());
    store.ensure_cloud_stream_service(STREAM_CONNECTION).await?;
    let service: String = sqlx::query_scalar(
        r#"SELECT "serviceId"::text FROM "CloudConnection" WHERE _id = $1::uuid"#,
    )
    .bind(STREAM_CONNECTION)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(ruled(&db.pool, "Service", &service).await?, took(&rules));
    Ok(())
}

/// Tells the ingest of this process that a connection or its stream keys changed, as the server
/// does that changed them.
fn connection_changed(connection_id: &str) {
    let token = Uuid::new_v4().to_string();
    let change = json!([CLOUD_STREAM_GENERATION_NAMESPACE, connection_id, token]);
    assert!(dispatch_bump_message(&change.to_string()));
}

/// A stream key that another server stopped is refused here too, also where no word of it came:
/// the servers share a cache, which each asks every second then (#18682).
#[tokio::test]
async fn a_stream_key_stopped_on_another_server_is_refused() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let current =
        json!({"current": {"hash": NODE_STREAM_HASH, "createdAt": "2026-12-01T00:00:00.000Z"}});
    add_connection(&db.pool, &db.project_id, STREAM_CONNECTION, "aws", &current).await?;
    let clock = ManualClock::new();
    let cache = Arc::new(LocalCacheBackend::new(100));
    let store = store_on(
        &db.pool,
        &clock,
        Setup {
            cache: Some(cache.clone()),
            ..Setup::default()
        },
    );
    let key = stream_key();
    assert!(store.find_cloud_stream("aws", &key).await?.is_some());

    sqlx::query(r#"UPDATE "CloudConnection" SET "streamKeyHashes" = NULL WHERE _id = $1::uuid"#)
        .bind(STREAM_CONNECTION)
        .execute(&db.pool)
        .await?;
    let shared_key = format!("{CLOUD_STREAM_GENERATION_NAMESPACE}-{STREAM_CONNECTION}");
    cache
        .set(&shared_key, "stopped".into(), Duration::from_secs(60))
        .await?;
    clock.advance(Duration::from_millis(1_001));
    assert!(store.find_cloud_stream("aws", &key).await?.is_none());
    Ok(())
}

#[test]
fn stream_keys_and_their_hashes_are_read_as_node_reads_them() {
    let secret = "ab".repeat(32);
    let valid = stream_key();
    // Node's `parseCloudStreamKey` of each (under ts-node).
    let parsed = [
        (valid.clone(), Some(STREAM_CONNECTION)),
        (format!("  {valid}  "), Some(STREAM_CONNECTION)),
        (
            format!("oucs_AAAAAAAA-6666-4777-8888-999999999999_{secret}"),
            None,
        ),
        (
            format!("oucs_{STREAM_CONNECTION}_{}", "AB".repeat(32)),
            None,
        ),
        (
            format!("oucs_{STREAM_CONNECTION}_{}", "ab".repeat(31)),
            None,
        ),
        (format!("ouxx_{STREAM_CONNECTION}_{secret}"), None),
        (format!("{valid}_x"), None),
        (String::new(), None),
        (format!("oucs_not-a-uuid_{secret}"), None),
        (format!("oucs_{}", "x".repeat(5000)), None),
    ];
    for (key, connection) in parsed {
        assert_eq!(parse_cloud_stream_key(&key).as_deref(), connection, "{key}");
    }

    // Node's `readCloudStreamKeyHashes` of each.
    let stored = json!({
        "current": {"hash": "cd".repeat(32), "createdAt": "2026-12-01T00:00:00.000Z"},
        "previous": [
            {"hash": "EF".repeat(32), "expiresAt": "2026-12-20T00:00:00.000Z"},
            {"hash": "ef".repeat(32), "expiresAt": "2026-12-20T00:00:00.000Z"},
            {"hash": "12".repeat(32), "expiresAt": "never"},
            {"hash": "34".repeat(32), "expiresAt": "2026-12-21T00:00:00.000Z"}
        ],
        "pushServiceAccount": "stream-pusher@my-project.iam.gserviceaccount.com"
    });
    let expires_at = Utc.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).single();
    let read = read_cloud_stream_key_hashes(Some(&stored));
    assert_eq!(
        read,
        CloudStreamKeyHashes {
            current: Some("cd".repeat(32)),
            previous: expires_at
                .map(|at| vec![("ef".repeat(32), at)])
                .unwrap_or_default(),
            push_service_account: Some(
                "stream-pusher@my-project.iam.gserviceaccount.com".to_string()
            ),
        }
    );
    for nothing in [
        json!({"current": {"hash": "cd".repeat(32)}}),
        json!({"current": {"hash": "short", "createdAt": "2026-12-01T00:00:00.000Z"}, "previous": ["x", null, [1], {"hash": "ef".repeat(32)}]}),
        Value::Null,
        json!([]),
        json!("text"),
        json!({"pushServiceAccount": "bad"}),
        json!({"current": [1], "previous": {"hash": "ef".repeat(32)}}),
    ] {
        assert_eq!(
            read_cloud_stream_key_hashes(Some(&nothing)),
            CloudStreamKeyHashes::default(),
            "{nothing}"
        );
    }
    assert_eq!(
        read_cloud_stream_key_hashes(None),
        CloudStreamKeyHashes::default()
    );

    // The live hashes: the current one, and a replaced one until it expires.
    let before = Utc.with_ymd_and_hms(2026, 12, 19, 0, 0, 0).single();
    let after = Utc.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).single();
    if let (Some(before), Some(after)) = (before, after) {
        let cd = "cd".repeat(32);
        let ef = "ef".repeat(32);
        assert_eq!(read.live(before), vec![cd.as_str(), ef.as_str()]);
        assert_eq!(read.live(after), vec![cd.as_str()]);
    }

    // Node's `isServiceAccountEmail` of each.
    let accounts = [
        ("stream-pusher@my-project.iam.gserviceaccount.com", true),
        ("short@my-project.iam.gserviceaccount.com", false),
        ("stream-pusher@-bad.iam.gserviceaccount.com", false),
        ("stream-pusher@my.project.iam.gserviceaccount.com", true),
        ("stream_pusher@my-project.iam.gserviceaccount.com", false),
        ("stream-pusher@my-project.gserviceaccount.com", false),
        ("@my-project.iam.gserviceaccount.com", false),
        ("a@b@my-project.iam.gserviceaccount.com", false),
        ("Stream-Pusher@my-project.iam.gserviceaccount.com", false),
        ("stream-pusher@.iam.gserviceaccount.com", false),
        (
            "stream-pusher-with-a-name-too-long@p.iam.gserviceaccount.com",
            false,
        ),
        ("no-at-sign.iam.gserviceaccount.com", false),
    ];
    for (account, is_one) in accounts {
        assert_eq!(is_service_account_email(account), is_one, "{account}");
    }
}

#[tokio::test]
async fn a_cloud_stream_is_found_by_a_live_key_of_its_connection_and_kept_as_node_keeps_it(
) -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let replaced = "34".repeat(32);
    let hashes = json!({
        "current": {"hash": NODE_STREAM_HASH, "createdAt": "2026-12-01T00:00:00.000Z"},
        "previous": [{"hash": replaced, "expiresAt": "2099-01-01T00:00:00.000Z"}],
        "pushServiceAccount": "stream-pusher@my-project.iam.gserviceaccount.com"
    });
    add_connection(&db.pool, &db.project_id, STREAM_CONNECTION, "aws", &hashes).await?;
    let clock = ManualClock::new();
    let store = store_on(&db.pool, &clock, Setup::default());
    let key = stream_key();

    let found = store
        .find_cloud_stream("aws", &format!(" {key} "))
        .await?
        .ok_or("the connection the key names")?;
    assert_eq!(found.connection_id, STREAM_CONNECTION);
    assert_eq!(found.project_id, db.project_id);
    assert_eq!(found.provider, "aws");
    assert_eq!(found.access_key_sha256, NODE_STREAM_HASH);
    assert_eq!(
        found.expected_service_account.as_deref(),
        Some("stream-pusher@my-project.iam.gserviceaccount.com")
    );
    assert!(found.enabled);
    // Another provider's route, a key of no connection's, or no key at all.
    assert!(store.find_cloud_stream("gcp", &key).await?.is_none());
    assert!(store.find_cloud_stream("AWS", &key).await?.is_none());
    let other_secret = format!("oucs_{STREAM_CONNECTION}_{}", "cd".repeat(32));
    assert!(store
        .find_cloud_stream("aws", &other_secret)
        .await?
        .is_none());
    assert!(store.find_cloud_stream("aws", "not-a-key").await?.is_none());
    let unknown = format!("oucs_{}_{}", key_of(11), "ab".repeat(32));
    assert!(store.find_cloud_stream("aws", &unknown).await?.is_none());

    // Kept a minute: a change of the row that nobody tells of is not seen until then.
    sqlx::query(
        r#"UPDATE "CloudConnection" SET "isEnabled" = false, "streamKeyHashes" = $2 WHERE _id = $1::uuid"#,
    )
    .bind(STREAM_CONNECTION)
    .bind(json!({"current": {"hash": sha256_hex(&other_secret), "createdAt": "2026-12-02T00:00:00.000Z"}}))
    .execute(&db.pool)
    .await?;
    assert!(store.find_cloud_stream("aws", &key).await?.is_some());
    clock.advance(Duration::from_millis(60_001));
    assert!(store.find_cloud_stream("aws", &key).await?.is_none());
    let replacing = store
        .find_cloud_stream("aws", &other_secret)
        .await?
        .ok_or("the connection's new key")?;
    assert!(!replacing.enabled);

    // A connection there is none of is remembered ten seconds; one that changed is read at once.
    let unknown_now = format!("oucs_{}_{}", key_of(11), "cd".repeat(32));
    assert!(store
        .find_cloud_stream("aws", &unknown_now)
        .await?
        .is_none());
    add_connection(
        &db.pool,
        &db.project_id,
        &key_of(11),
        "aws",
        &json!({"current": {"hash": sha256_hex(&unknown_now), "createdAt": "2026-12-02T00:00:00.000Z"}}),
    )
    .await?;
    assert!(store
        .find_cloud_stream("aws", &unknown_now)
        .await?
        .is_none());
    clock.advance(Duration::from_millis(10_001));
    assert!(store
        .find_cloud_stream("aws", &unknown_now)
        .await?
        .is_some());
    sqlx::query(r#"UPDATE "CloudConnection" SET "deletedAt" = now() WHERE _id = $1::uuid"#)
        .bind(key_of(11))
        .execute(&db.pool)
        .await?;
    assert!(store
        .find_cloud_stream("aws", &unknown_now)
        .await?
        .is_some());
    connection_changed(&key_of(11));
    assert!(store
        .find_cloud_stream("aws", &unknown_now)
        .await?
        .is_none());

    // A replaced key still works until it expires, and not after.
    let replaced_key_connection = key_of(12);
    let replaced_key = format!("oucs_{replaced_key_connection}_{}", "ab".repeat(32));
    let replaced_hash = sha256_hex(&replaced_key);
    add_connection(
        &db.pool,
        &db.project_id,
        &replaced_key_connection,
        "gcp",
        &json!({
            "current": {"hash": "cd".repeat(32), "createdAt": "2026-12-02T00:00:00.000Z"},
            "previous": [
                {"hash": replaced_hash, "expiresAt": "2001-01-01T00:00:00.000Z"}
            ]
        }),
    )
    .await?;
    // Which connections hold a key at all is read again after ten seconds.
    clock.advance(Duration::from_millis(10_001));
    assert!(store
        .find_cloud_stream("gcp", &replaced_key)
        .await?
        .is_none());
    sqlx::query(r#"UPDATE "CloudConnection" SET "streamKeyHashes" = $2 WHERE _id = $1::uuid"#)
        .bind(&replaced_key_connection)
        .bind(json!({
            "current": {"hash": "cd".repeat(32), "createdAt": "2026-12-02T00:00:00.000Z"},
            "previous": [{"hash": replaced_hash, "expiresAt": "2099-01-01T00:00:00.000Z"}]
        }))
        .execute(&db.pool)
        .await?;
    connection_changed(&replaced_key_connection);
    assert!(store
        .find_cloud_stream("gcp", &replaced_key)
        .await?
        .is_some());

    // A database that cannot be read says so.
    let unreadable = store_on(&closed(&db.pool).await, &clock, Setup::default());
    assert!(matches!(
        unreadable.find_cloud_stream("aws", &key).await,
        Err(IngestionKeyError::Unavailable(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_stream_is_answered_for_its_key_as_node_answers_it() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let current =
        json!({"current": {"hash": NODE_STREAM_HASH, "createdAt": "2026-12-01T00:00:00.000Z"}});
    add_connection(&db.pool, &db.project_id, STREAM_CONNECTION, "aws", &current).await?;
    let pushed = format!("oucs_{}_{}", key_of(13), "ab".repeat(32));
    let pushed_hashes =
        json!({"current": {"hash": sha256_hex(&pushed), "createdAt": "2026-12-01T00:00:00.000Z"}});
    add_connection(&db.pool, &db.project_id, &key_of(13), "gcp", &pushed_hashes).await?;
    let clock = ManualClock::new();
    let store = store_on(&db.pool, &clock, Setup::default());
    let (app, oidc) = routes_and_oidc(store.clone())?;
    let key = stream_key();
    let delivery = json!({"requestId": "delivery-1", "timestamp": 1, "records": []}).to_string();
    let firehose = |access_key: Option<&str>| {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/logs")
            .header("x-amz-firehose-request-id", "delivery-1")
            .header("content-type", "application/json");
        if let Some(access_key) = access_key {
            request = request.header("x-amz-firehose-access-key", access_key);
        }
        request.body(Body::from(delivery.clone()))
    };
    let answer_of = |app: axum::Router, request: Request<Body>| async move {
        let response = app.oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let body: Value = serde_json::from_slice(&bytes)?;
        Ok::<_, Box<dyn std::error::Error>>((status, body))
    };

    // Firehose: no key and a wrong key are both a wrong key, in Node's words.
    for access_key in [None, Some("not-a-key"), Some(pushed.as_str())] {
        let (status, body) = answer_of(app.clone(), firehose(access_key)?).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{access_key:?}");
        assert_eq!(body["requestId"], "delivery-1");
        assert_eq!(body["errorMessage"], WRONG_STREAM_KEY_MESSAGE);
    }
    let (status, body) = answer_of(app.clone(), firehose(Some(&key))?).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.get("errorMessage"), None);

    // Pub/Sub: a token whose audience is no live key, and the right one.
    let push = |token: &str| {
        Request::builder()
            .method(Method::POST)
            .uri("/gcp-pubsub/v1/logs")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"message": {"data": base64_of("{}"), "messageId": "m-1"}}).to_string(),
            ))
    };
    for (token, audience) in [("wrong", key.as_str()), ("right", pushed.as_str())] {
        oidc.register_token(
            token,
            OidcClaims {
                audience: audience.to_string(),
                email: "stream-pusher@my-project.iam.gserviceaccount.com".to_string(),
            },
        );
    }
    let (status, body) = answer_of(app.clone(), push("wrong")?).await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "error": PUBSUB_WRONG_KEY_MESSAGE })
        )
    );
    let response = app.clone().oneshot(push("right")?).await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    // A connection switched off: 403, once what was read of it is let go.
    sqlx::query(r#"UPDATE "CloudConnection" SET "isEnabled" = false"#)
        .execute(&db.pool)
        .await?;
    connection_changed(STREAM_CONNECTION);
    connection_changed(&key_of(13));
    let (status, body) = answer_of(app.clone(), firehose(Some(&key))?).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["errorMessage"], STREAM_CONNECTION_OFF_MESSAGE);
    let (status, body) = answer_of(app.clone(), push("right")?).await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::FORBIDDEN,
            json!({ "error": STREAM_CONNECTION_OFF_MESSAGE })
        )
    );

    // A database that cannot be read: what each sender is told to send again.
    let (unreadable, unreadable_oidc) =
        routes_and_oidc(store_on(&closed(&db.pool).await, &clock, Setup::default()))?;
    let (status, body) = answer_of(unreadable.clone(), firehose(Some(&key))?).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["errorMessage"], FIREHOSE_NOT_TAKEN_MESSAGE);
    unreadable_oidc.register_token(
        "right",
        OidcClaims {
            audience: pushed.clone(),
            email: "stream-pusher@my-project.iam.gserviceaccount.com".to_string(),
        },
    );
    let (status, body) = answer_of(unreadable, push("right")?).await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": PUBSUB_NOT_TAKEN_MESSAGE })
        )
    );
    Ok(())
}

fn sha256_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(text.as_bytes()))
}
