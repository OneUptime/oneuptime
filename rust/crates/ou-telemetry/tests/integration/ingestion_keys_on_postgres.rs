//! The telemetry ingestion keys on PostgreSQL, read as Node's
//! `TelemetryIngestionKeyService.getPolicyFromSecretKey` reads them: rows as
//! Node writes them (the values below were made by Node's own code), what
//! is kept of them and for how long, their generations on Valkey, the
//! project's admission, and Node's answers on the OTLP routes for a missing,
//! wrong, disabled, expired and right key.

use async_trait::async_trait;
use axum::body::Body;
use chrono::{DateTime, Duration as Span, TimeZone, Utc};
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_cache::{CacheBackend, LocalCacheBackend, PubSubBackend, ValkeyCacheBackend};
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_db_ch::WalConfig;
use ou_db_pg::presented_keys::{write_down_holders, PRESENTED_KEY_COLUMNS};
use ou_telemetry::auth::{
    InMemoryBudgetGate, InMemoryQueueShedder, InMemoryRpmLimiter, KeyLookup, KeyLookupOutcome,
    TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType, TelemetryIngestionSwitch,
    DISABLED_INGESTION_KEY_MESSAGE, EXPIRED_INGESTION_KEY_MESSAGE, HEADER_ONEUPTIME_TOKEN,
    INVALID_INGESTION_TOKEN_MESSAGE, MISSING_INGESTION_TOKEN_MESSAGE,
    UNEXPLAINED_SERVER_ERROR_MESSAGE,
};
use ou_telemetry::cache_generations::CACHE_GENERATIONS_CHANNEL;
use ou_telemetry::ingestion_keys::{
    forget_project_admission, is_uuid, secret_digest, secret_digests_match, BillingDisabled,
    IngestionKeyError, KeySecrets, PayAsYouGo, PgIngestionKeys, ProjectAdmission,
    LAST_USED_THROTTLE, PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE, PROJECT_BLOCKED_MESSAGE,
    PROTECTED_AT_REST_MARKER, TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE,
};
use ou_telemetry::otlp_http::{
    build_otlp_http_router, InMemoryPipelineConfigProvider, OtlpIngestService,
};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::ttl_cache::ManualClock;
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Values Node's own code made, run with ts-node under ENCRYPTION_SECRET
/// [`node_secret`] (the rotated key's under [`node_previous_secret`]):
/// `PresentedKey.hash(key, TableColumnType.ObjectID)`,
/// `Encryption.encrypt(key)` and `SecretDigest.of(key)`.
const SERVER: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const NODE_SERVER_HASH: &str = "d45a36ae857bcd1bdd59013adc2b3858def29e266a20742c390e36baa59d405c";
const NODE_SERVER_SEALED: &str =
    "U2FsdGVkX1/62SLfaqJWKJBZWxwkrAx3LKeQxS9Lm67ANFQg9JUtcEQ2rWcx8QK3vAn6rNM5oOc4CyjVjBxodQ==";
const NODE_SERVER_DIGEST: &str = "feaccd25ce867dc960f61b94779548561495698b66009d74b0ce5893b8383858";
const ROTATED: &str = "22222222-3333-4444-8555-666666666666";
const NODE_ROTATED_HASH: &str = "52a99f0a18e0563405817f9eb359d4385d09c999edfce3729af39cffb8a1d2fa";
const NODE_ROTATED_SEALED: &str =
    "U2FsdGVkX1/JoWecXsRD9UFxucrWXSEqLxWUi42ar7+HeW74zjLdJKo1s6AQrNIJ0mtaDOfF03AjHXvUeNH3jg==";

fn node_secret() -> String {
    concat!("ingest-keys-", "fixture-", "secret").to_string()
}

fn node_previous_secret() -> String {
    concat!("ingest-keys-", "previous-", "secret").to_string()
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
    let project_id = add_project(&pool).await?;
    Ok(Some(Db {
        _db: db,
        pool,
        project_id,
    }))
}

async fn add_project(pool: &PgPool) -> Result<String, sqlx::Error> {
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'P', $2)"#,
    )
    .bind(&project_id)
    .bind(format!("p-{project_id}"))
    .execute(pool)
    .await?;
    Ok(project_id)
}

/// A key row as Node writes it.
#[derive(Debug, Clone)]
struct Row {
    id: String,
    sealed: String,
    hash: Option<String>,
    key_type: &'static str,
    allowed_origins: Value,
    pinned: Option<&'static str>,
    enabled: bool,
    expires_at: Option<DateTime<Utc>>,
    rpm: Option<i32>,
}

impl Row {
    /// A server key `key` as Node writes one under `secret`: the key
    /// encrypted, and its lookup hash.
    fn of(key: &str, secret: &str) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            sealed: encrypt(key, secret),
            hash: Some(legacy_hash_bare(&key.trim().to_lowercase(), secret)),
            key_type: "Server",
            allowed_origins: json!([]),
            pinned: None,
            enabled: true,
            expires_at: None,
            rpm: None,
        }
    }

    /// The row Node wrote of [`SERVER`].
    fn node_server() -> Self {
        Self {
            sealed: NODE_SERVER_SEALED.into(),
            hash: Some(NODE_SERVER_HASH.into()),
            ..Self::of(SERVER, &node_secret())
        }
    }
}

async fn insert(pool: &PgPool, project_id: &str, row: &Row) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey" ("_id", "projectId", "name", "version", "secretKey", "secretKeyHash", "keyType", "allowedOrigins", "pinnedServiceName", "isEnabled", "expiresAt", "requestsPerMinuteLimit") VALUES ($1::uuid, $2::uuid, 'Key', 1, $3, $4, $5, $6, $7, $8, $9, $10)"#,
    )
    .bind(&row.id)
    .bind(project_id)
    .bind(&row.sealed)
    .bind(&row.hash)
    .bind(row.key_type)
    .bind(&row.allowed_origins)
    .bind(row.pinned)
    .bind(row.enabled)
    .bind(row.expires_at)
    .bind(row.rpm)
    .execute(pool)
    .await?;
    Ok(())
}

async fn set_enabled(pool: &PgPool, id: &str, enabled: bool) -> Result<(), sqlx::Error> {
    sqlx::query(r#"UPDATE "TelemetryIngestionKey" SET "isEnabled" = $1 WHERE _id = $2::uuid"#)
        .bind(enabled)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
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

struct Setup {
    secrets: KeySecrets,
    cache: Option<Arc<dyn CacheBackend>>,
    pubsub: Option<Arc<dyn PubSubBackend>>,
    billing: Arc<dyn PayAsYouGo>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            secrets: KeySecrets::new(node_secret(), None),
            cache: None,
            pubsub: None,
            billing: Arc::new(BillingDisabled),
        }
    }
}

fn keys_on(pool: &PgPool, clock: &Arc<ManualClock>, setup: Setup) -> PgIngestionKeys {
    let admission = Arc::new(ProjectAdmission::new(
        pool.clone(),
        setup.billing,
        clock.clone(),
    ));
    PgIngestionKeys::new(
        pool.clone(),
        setup.secrets,
        setup.cache,
        setup.pubsub,
        admission,
        clock.clone(),
    )
}

async fn found(
    keys: &PgIngestionKeys,
    key: &str,
) -> Result<TelemetryIngestionKeyPolicy, Box<dyn std::error::Error>> {
    Ok(keys
        .resolve(key)
        .await?
        .ok_or_else(|| format!("no key is {key}"))?)
}

#[tokio::test]
async fn a_key_node_wrote_is_found_by_the_key_as_node_finds_it() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let row = Row::node_server();
    insert(&db.pool, &db.project_id, &row).await?;
    let clock = ManualClock::new();
    let keys = keys_on(&db.pool, &clock, Setup::default());

    // Node's lookup hash and ciphertext are Rust's.
    assert_eq!(legacy_hash_bare(SERVER, &node_secret()), NODE_SERVER_HASH);
    assert_eq!(
        keys.secrets().reveal(NODE_SERVER_SEALED).as_deref(),
        Some(SERVER)
    );
    assert_eq!(secret_digest(SERVER), NODE_SERVER_DIGEST);
    assert_eq!(secret_digest(&SERVER.to_uppercase()), NODE_SERVER_DIGEST);
    assert!(secret_digests_match(NODE_SERVER_DIGEST, NODE_SERVER_DIGEST));
    assert!(!secret_digests_match(NODE_SERVER_DIGEST, "short"));

    let policy = found(&keys, SERVER).await?;
    assert_eq!(policy.ingestion_key_id, row.id);
    assert_eq!(policy.project_id, db.project_id);
    assert_eq!(policy.key_type, TelemetryIngestionKeyType::Server);
    // A key in capitals is the same key (an ObjectID is compared lower-cased).
    let upper = found(&keys, &SERVER.to_uppercase()).await?;
    assert_eq!(upper.ingestion_key_id, row.id);

    // Not a UUID, or no key's: none.
    assert!(keys.resolve(&format!(" {SERVER}")).await?.is_none());
    assert!(keys.resolve(&key_of(7)).await?.is_none());
    assert!(!is_uuid("not-a-key"));

    // By its id, with its secret (Fivetran's signature check).
    let (by_id, secret) = keys
        .key_by_id(&row.id.to_uppercase())
        .await?
        .ok_or("the key by its id")?;
    assert_eq!(by_id.ingestion_key_id, row.id);
    assert_eq!(secret, SERVER);
    assert!(keys.key_by_id("not-a-uuid").await?.is_none());
    assert!(keys.key_by_id(&Uuid::new_v4().to_string()).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn a_keys_policy_is_built_as_nodes_to_cached_policy_builds_it() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let secret = node_secret();
    let expires_at = Utc
        .with_ymd_and_hms(2099, 1, 2, 3, 4, 5)
        .single()
        .ok_or("a time")?;
    // The rows Node's `toCachedPolicy` was run on (under ts-node), and what it gave.
    let browser = Row {
        key_type: "Browser",
        allowed_origins: json!([
            "https://a.example.com",
            " ",
            "",
            7,
            "  https://b.example.com  "
        ]),
        pinned: Some("  checkout  "),
        expires_at: Some(expires_at),
        rpm: Some(120),
        ..Row::of(&key_of(1), &secret)
    };
    let lower_case_type = Row {
        key_type: "browser",
        allowed_origins: json!("x"),
        pinned: Some("   "),
        enabled: false,
        rpm: Some(0),
        ..Row::of(&key_of(2), &secret)
    };
    let mobile = Row {
        key_type: "Mobile",
        rpm: Some(-3),
        ..Row::of(&key_of(3), &secret)
    };
    for row in [&browser, &lower_case_type, &mobile] {
        insert(&db.pool, &db.project_id, row).await?;
    }
    let clock = ManualClock::new();
    let keys = keys_on(&db.pool, &clock, Setup::default());

    let policy = found(&keys, &key_of(1)).await?;
    assert_eq!(policy.key_type, TelemetryIngestionKeyType::Browser);
    assert_eq!(
        policy.allowed_origins,
        vec!["https://a.example.com", "  https://b.example.com  "]
    );
    assert_eq!(policy.pinned_service_name.as_deref(), Some("checkout"));
    assert!(policy.is_enabled);
    assert_eq!(policy.expires_at, Some(expires_at));
    assert_eq!(policy.requests_per_minute_limit, Some(120));

    let policy = found(&keys, &key_of(2)).await?;
    assert_eq!(policy.key_type, TelemetryIngestionKeyType::Server);
    assert!(policy.allowed_origins.is_empty());
    assert_eq!(policy.pinned_service_name, None);
    assert!(!policy.is_enabled);
    assert_eq!(policy.expires_at, None);
    assert_eq!(policy.requests_per_minute_limit, None);

    let policy = found(&keys, &key_of(3)).await?;
    assert_eq!(policy.key_type, TelemetryIngestionKeyType::Mobile);
    assert!(policy.is_enabled);
    assert_eq!(policy.requests_per_minute_limit, None);
    Ok(())
}

#[tokio::test]
async fn a_key_written_under_the_previous_secret_is_found_during_a_rotation() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let row = Row {
        sealed: NODE_ROTATED_SEALED.into(),
        hash: Some(NODE_ROTATED_HASH.into()),
        ..Row::of(ROTATED, &node_previous_secret())
    };
    insert(&db.pool, &db.project_id, &row).await?;
    let clock = ManualClock::new();

    let rotating = keys_on(
        &db.pool,
        &clock,
        Setup {
            secrets: KeySecrets::new(node_secret(), Some(node_previous_secret())),
            ..Setup::default()
        },
    );
    assert_eq!(found(&rotating, ROTATED).await?.ingestion_key_id, row.id);
    // The secrets are never printed.
    let printed = format!("{rotating:?}");
    assert!(!printed.contains(&node_secret()));
    assert!(!printed.contains(&node_previous_secret()));

    // Without the previous secret the key is not found; a previous secret
    // that is empty, or the current one, is none.
    for previous in [None, Some(String::new()), Some(node_secret())] {
        let keys = keys_on(
            &db.pool,
            &clock,
            Setup {
                secrets: KeySecrets::new(node_secret(), previous),
                ..Setup::default()
            },
        );
        assert!(keys.resolve(ROTATED).await?.is_none());
    }
    // Ciphertext no secret opens is no key.
    assert_eq!(rotating.secrets().reveal("U2FsdGVkX1broken"), None);
    Ok(())
}

#[tokio::test]
async fn a_key_stored_as_written_is_found_until_the_keys_are_protected_at_rest() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    // A key an older release wrote as it was given, with no lookup hash.
    let as_written = key_of(4);
    let row = Row {
        sealed: as_written.clone(),
        hash: None,
        ..Row::of(&as_written, &node_secret())
    };
    insert(&db.pool, &db.project_id, &row).await?;
    let clock = ManualClock::new();
    let keys = keys_on(&db.pool, &clock, Setup::default());
    assert_eq!(found(&keys, &as_written).await?.ingestion_key_id, row.id);

    // Once the installation records that every key is protected, a key is
    // looked up by its hash alone: what a process found is kept a minute.
    sqlx::query(
        r#"INSERT INTO "DataMigrations" ("version", "name", "executed", "executedAt") VALUES (1, $1, true, now())"#,
    )
    .bind(PROTECTED_AT_REST_MARKER)
    .execute(&db.pool)
    .await?;
    let other = key_of(5);
    insert(
        &db.pool,
        &db.project_id,
        &Row {
            sealed: other.clone(),
            hash: None,
            ..Row::of(&other, &node_secret())
        },
    )
    .await?;
    assert!(keys.resolve(&other).await?.is_some());
    let fresh = keys_on(&db.pool, &clock, Setup::default());
    assert!(fresh.resolve(&as_written).await?.is_none());
    clock.advance(Duration::from_secs(61));
    assert!(keys.resolve(&as_written).await?.is_none());

    // A database that cannot say counts as one that may hold keys as written.
    sqlx::query(r#"ALTER TABLE "DataMigrations" RENAME TO "DataMigrationsElsewhere""#)
        .execute(&db.pool)
        .await?;
    let unsure = keys_on(&db.pool, &clock, Setup::default());
    assert!(unsure.resolve(&as_written).await?.is_some());
    Ok(())
}

/// The ingestion keys of an older release that share their secret, each stored in its own way. What is
/// sent with it is the one's that was made last, as it was until now, whatever an older one is: turned
/// off, expired or another project's. When that one is gone, what its senders go on sending is the
/// next one's in its project, and never the other project's.
#[tokio::test]
async fn a_secret_that_ingestion_keys_share_is_the_newests() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let (ours, theirs) = (&db.project_id, &add_project(&db.pool).await?);
    let (secret, previous) = (node_secret(), node_previous_secret());
    let clock = ManualClock::new();
    let (current, rotated) = (Some(secret.as_str()), Some(previous.as_str()));
    let stored = [
        (current, current),
        (rotated, current),
        (None, current),
        (None, None),
    ];
    let column = PRESENTED_KEY_COLUMNS
        .iter()
        .find(|listed| listed.table == "TelemetryIngestionKey")
        .ok_or("the column is listed")?;
    for (n, (newests, olders)) in (100..).zip(stored) {
        let key = key_of(n);
        let row = |secret: Option<&str>| match secret {
            Some(secret) => Row::of(&key, secret),
            None => Row {
                sealed: key.clone(),
                hash: None,
                ..Row::of(&key, "")
            },
        };
        let in_use = row(newests);
        let off = Row {
            enabled: false,
            ..row(olders)
        };
        let expired = Row {
            expires_at: Some(Utc::now() - Span::minutes(1)),
            ..row(olders)
        };
        // One day after the other.
        for (age, (project, row)) in (0..).zip([
            (ours, &in_use),
            (theirs, &row(olders)),
            (ours, &off),
            (ours, &expired),
        ]) {
            insert(&db.pool, project, row).await?;
            sqlx::query(
                r#"UPDATE "TelemetryIngestionKey" SET "createdAt" = now() - make_interval(days => $2)
                   WHERE _id = $1::uuid"#,
            )
            .bind(&row.id)
            .bind(age)
            .execute(&db.pool)
            .await?;
        }
        // Read anew each time.
        let keys = || {
            let secrets = KeySecrets::new(secret.clone(), Some(previous.clone()));
            let setup = Setup {
                secrets,
                ..Setup::default()
            };
            keys_on(&db.pool, &clock, setup)
        };
        assert_eq!(found(&keys(), &key).await?.ingestion_key_id, in_use.id);

        let given = [(key.clone(), Uuid::parse_str(theirs)?)];
        write_down_holders(&db.pool, column, &given, (&secret, rotated)).await?;
        for holder in [&in_use, &off, &expired] {
            assert_eq!(found(&keys(), &key).await?.ingestion_key_id, holder.id);
            sqlx::query(r#"DELETE FROM "TelemetryIngestionKey" WHERE _id = $1::uuid"#)
                .bind(&holder.id)
                .execute(&db.pool)
                .await?;
        }
        assert_eq!(keys().resolve(&key).await?, None, "the other project's");
    }
    Ok(())
}

#[tokio::test]
async fn what_is_found_is_kept_as_node_keeps_it() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let row = Row::node_server();
    insert(&db.pool, &db.project_id, &row).await?;
    let clock = ManualClock::new();
    let keys = keys_on(&db.pool, &clock, Setup::default());

    // A key no key is: remembered ten seconds.
    let unknown = key_of(8);
    assert!(keys.resolve(&unknown).await?.is_none());
    insert(&db.pool, &db.project_id, &Row::of(&unknown, &node_secret())).await?;
    assert!(keys.resolve(&unknown).await?.is_none());
    clock.advance(Duration::from_millis(10_001));
    assert!(keys.resolve(&unknown).await?.is_some());

    // A key read the first time is kept a second; then a minute.
    assert!(found(&keys, SERVER).await?.is_enabled);
    set_enabled(&db.pool, &row.id, false).await?;
    assert!(found(&keys, SERVER).await?.is_enabled);
    clock.advance(Duration::from_millis(1_001));
    assert!(!found(&keys, SERVER).await?.is_enabled);
    set_enabled(&db.pool, &row.id, true).await?;
    clock.advance(Duration::from_secs(59));
    assert!(!found(&keys, SERVER).await?.is_enabled);
    clock.advance(Duration::from_millis(1_001));
    assert!(found(&keys, SERVER).await?.is_enabled);

    // A change this process makes is seen at once.
    set_enabled(&db.pool, &row.id, false).await?;
    keys.forget_keys(&[row.id.to_uppercase(), String::new()])
        .await;
    assert!(!found(&keys, SERVER).await?.is_enabled);

    // Reads that ask for the same key together share one.
    let fresh = keys_on(&db.pool, &clock, Setup::default());
    let (one, two) = tokio::join!(fresh.resolve(SERVER), fresh.resolve(SERVER));
    assert_eq!(one?, two?);
    Ok(())
}

/// `secret` resolved while this process changes the key `key_id`: the read
/// waits on a lock of the key table until the change has been made.
async fn read_while_changed(
    pool: &PgPool,
    keys: &Arc<PgIngestionKeys>,
    secret: &str,
    key_id: &str,
) -> Result<Option<TelemetryIngestionKeyPolicy>, Box<dyn std::error::Error>> {
    let mut lock = pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "TelemetryIngestionKey" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *lock)
        .await?;
    let reader = Arc::clone(keys);
    let presented = secret.to_string();
    let read = tokio::spawn(async move { reader.resolve(&presented).await });
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                r#"SELECT count(*) FROM pg_locks WHERE database = (SELECT oid FROM pg_database WHERE datname = current_database()) AND relation = '"TelemetryIngestionKey"'::regclass AND NOT granted"#,
            )
            .fetch_one(pool)
            .await?;
            if waiting > 0 {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    keys.forget_keys(&[key_id.to_string()]).await;
    lock.commit().await?;
    Ok(tokio::time::timeout(Duration::from_secs(30), read).await???)
}

#[tokio::test]
async fn what_is_read_while_this_process_changes_a_key_is_not_kept() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let row = Row::node_server();
    insert(&db.pool, &db.project_id, &row).await?;
    let clock = ManualClock::new();
    let keys = Arc::new(keys_on(&db.pool, &clock, Setup::default()));

    // No key, read while a key changes: not remembered as none.
    let unknown = key_of(9);
    assert!(read_while_changed(&db.pool, &keys, &unknown, &row.id)
        .await?
        .is_none());
    insert(&db.pool, &db.project_id, &Row::of(&unknown, &node_secret())).await?;
    assert!(keys.resolve(&unknown).await?.is_some());

    // A key read the first time while it changes: not kept for its second.
    let read = read_while_changed(&db.pool, &keys, SERVER, &row.id)
        .await?
        .ok_or("the key is found")?;
    assert!(read.is_enabled);
    set_enabled(&db.pool, &row.id, false).await?;
    assert!(!found(&keys, SERVER).await?.is_enabled);
    Ok(())
}

#[tokio::test]
async fn a_key_known_by_a_secret_another_key_now_holds_is_read_as_a_first_read() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let first = Row::node_server();
    insert(&db.pool, &db.project_id, &first).await?;
    let clock = ManualClock::new();
    let keys = keys_on(&db.pool, &clock, Setup::default());
    assert_eq!(found(&keys, SERVER).await?.ingestion_key_id, first.id);

    // The key is deleted, and another key is made with its secret.
    sqlx::query(r#"UPDATE "TelemetryIngestionKey" SET "deletedAt" = now() WHERE _id = $1::uuid"#)
        .bind(&first.id)
        .execute(&db.pool)
        .await?;
    let second = Row::node_server();
    insert(&db.pool, &db.project_id, &second).await?;
    clock.advance(Duration::from_millis(1_001));
    let policy = found(&keys, SERVER).await?;
    assert_eq!(policy.ingestion_key_id, second.id);

    // Read the first time, it is kept a second, not a minute.
    set_enabled(&db.pool, &second.id, false).await?;
    assert!(found(&keys, SERVER).await?.is_enabled);
    clock.advance(Duration::from_millis(1_001));
    assert!(!found(&keys, SERVER).await?.is_enabled);
    Ok(())
}

#[tokio::test]
async fn a_change_node_makes_to_a_key_is_seen_through_its_generation_on_valkey() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let Some(db) = db().await? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let row = Row::node_server();
    insert(&db.pool, &db.project_id, &row).await?;
    let clock = ManualClock::new();
    let mut heard = valkey.subscribe(CACHE_GENERATIONS_CHANNEL).await?;
    let keys = keys_on(
        &db.pool,
        &clock,
        Setup {
            cache: Some(valkey.clone()),
            pubsub: Some(valkey.clone()),
            ..Setup::default()
        },
    );
    let shared_key = format!("{TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE}-{}", row.id);

    assert!(found(&keys, SERVER).await?.is_enabled);
    clock.advance(Duration::from_millis(1_001));
    assert!(found(&keys, SERVER).await?.is_enabled);
    set_enabled(&db.pool, &row.id, false).await?;
    // Kept a minute under the key's generation...
    assert!(found(&keys, SERVER).await?.is_enabled);
    // ...until Node changes the key: its service starts a new generation.
    valkey
        .set(
            &shared_key,
            "mknode-0123456789ab".into(),
            Duration::from_secs(60),
        )
        .await?;
    clock.advance(Duration::from_millis(1_001));
    assert!(!found(&keys, SERVER).await?.is_enabled);

    // A change this process makes starts one Node's processes read, and is announced.
    keys.forget_keys(std::slice::from_ref(&row.id)).await;
    let token = valkey.get(&shared_key).await?.ok_or("a new generation")?;
    assert_ne!(token, "mknode-0123456789ab");
    let announced = loop {
        let message = tokio::time::timeout(Duration::from_secs(5), heard.recv())
            .await?
            .ok_or("an announcement")?;
        if message.contains(&row.id) {
            break message;
        }
    };
    assert_eq!(
        serde_json::from_str::<Value>(&announced)?,
        json!([TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE, row.id, token])
    );
    valkey.delete(&shared_key).await?;
    Ok(())
}

#[tokio::test]
async fn a_usable_keys_project_is_held_to_the_admission_on_every_use() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let row = Row::node_server();
    insert(&db.pool, &db.project_id, &row).await?;
    let disabled = Row {
        enabled: false,
        ..Row::of(&key_of(9), &node_secret())
    };
    let expired = Row {
        expires_at: Some(Utc::now() - Span::minutes(1)),
        ..Row::of(&key_of(10), &node_secret())
    };
    insert(&db.pool, &db.project_id, &disabled).await?;
    insert(&db.pool, &db.project_id, &expired).await?;
    let clock = ManualClock::new();
    let billing = Arc::new(Billing::default());
    let keys = keys_on(
        &db.pool,
        &clock,
        Setup {
            billing: billing.clone(),
            ..Setup::default()
        },
    );
    assert!(keys.resolve(SERVER).await?.is_some());

    // Billing is asked on every use, even of a key that is kept.
    billing.unpaid.lock().insert(db.project_id.clone());
    assert_eq!(
        keys.resolve(SERVER).await,
        Err(IngestionKeyError::PaymentRequired(
            PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.into()
        ))
    );
    // A key that cannot be used is answered as it is, whatever billing says.
    assert!(!found(&keys, &key_of(9)).await?.is_enabled);
    assert!(found(&keys, &key_of(10)).await?.expires_at.is_some());
    billing.unpaid.lock().clear();

    // A blocked project is refused, as read a minute ago.
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE _id = $1::uuid"#)
        .bind(&db.project_id)
        .execute(&db.pool)
        .await?;
    assert!(keys.resolve(SERVER).await?.is_some());
    clock.advance(Duration::from_millis(60_001));
    assert_eq!(
        keys.resolve(SERVER).await,
        Err(IngestionKeyError::ProjectBlocked(
            PROJECT_BLOCKED_MESSAGE.into()
        ))
    );
    let admission = keys.admission();
    // Invalid or nonexistent projects fail closed (never admitted).
    assert!(admission.is_project_blocked("not-a-project").await?);
    assert!(
        admission
            .is_project_blocked(&Uuid::new_v4().to_string())
            .await?
    );
    assert!(
        admission
            .is_project_blocked(&db.project_id.to_uppercase())
            .await?
    );
    Ok(())
}

#[tokio::test]
async fn a_session_holding_a_key_reads_it_as_it_stands() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let row = Row::node_server();
    insert(&db.pool, &db.project_id, &row).await?;
    let clock = ManualClock::new();
    let keys = keys_on(&db.pool, &clock, Setup::default());
    let digest = secret_digest(SERVER);

    let current = keys
        .current_policy_by_id(&row.id, &digest)
        .await?
        .ok_or("the key as it stands")?;
    assert_eq!(current.ingestion_key_id, row.id);
    // Another secret's digest, an id no key has, or no id: none.
    assert!(keys
        .current_policy_by_id(&row.id, &secret_digest(&key_of(11)))
        .await?
        .is_none());
    assert!(keys
        .current_policy_by_id(&Uuid::new_v4().to_string(), &digest)
        .await?
        .is_none());
    assert!(keys
        .current_policy_by_id("not-a-key", &digest)
        .await?
        .is_none());

    // Read again every five seconds.
    set_enabled(&db.pool, &row.id, false).await?;
    let kept = keys.current_policy_by_id(&row.id, &digest).await?;
    assert!(kept.ok_or("kept")?.is_enabled);
    clock.advance(Duration::from_millis(5_001));
    let read = keys.current_policy_by_id(&row.id, &digest).await?;
    assert!(!read.ok_or("read again")?.is_enabled);

    // While the database cannot be read, what was read is served for up to a minute.
    db.pool.close().await;
    clock.advance(Duration::from_millis(5_001));
    let stale = keys.current_policy_by_id(&row.id, &digest).await?;
    assert!(!stale.ok_or("served stale")?.is_enabled);
    clock.advance(Duration::from_secs(56));
    assert!(matches!(
        keys.current_policy_by_id(&row.id, &digest).await,
        Err(IngestionKeyError::Unavailable(_))
    ));
    assert!(matches!(
        keys.current_policy_by_id(&Uuid::new_v4().to_string(), &digest)
            .await,
        Err(IngestionKeyError::Unavailable(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_keys_use_is_stamped_at_most_every_five_minutes_without_touching_updated_at() -> TestResult
{
    let Some(db) = db().await? else {
        return Ok(());
    };
    let row = Row::node_server();
    insert(&db.pool, &db.project_id, &row).await?;
    let clock = ManualClock::new();
    let keys = keys_on(&db.pool, &clock, Setup::default());
    let read = |pool: PgPool, id: String| async move {
        sqlx::query_as::<_, (Option<DateTime<Utc>>, DateTime<Utc>)>(
            r#"SELECT "lastUsedAt", "updatedAt" FROM "TelemetryIngestionKey" WHERE _id = $1::uuid"#,
        )
        .bind(id)
        .fetch_one(&pool)
        .await
    };
    let (_, updated_at) = read(db.pool.clone(), row.id.clone()).await?;

    KeyLookup::mark_used(&keys, &row.id).await;
    let (first, after) = read(db.pool.clone(), row.id.clone()).await?;
    let first = first.ok_or("stamped")?;
    assert_eq!(after, updated_at);

    keys.mark_used(&row.id).await;
    assert_eq!(read(db.pool.clone(), row.id.clone()).await?.0, Some(first));
    clock.advance(LAST_USED_THROTTLE + Duration::from_millis(1));
    keys.mark_used(&row.id).await;
    let (again, _) = read(db.pool.clone(), row.id.clone()).await?;
    assert!(again.ok_or("stamped again")? > first);

    // A stamp that cannot be written is logged, never told to the sender.
    db.pool.close().await;
    clock.advance(LAST_USED_THROTTLE + Duration::from_millis(1));
    keys.mark_used(&row.id).await;
    Ok(())
}

#[tokio::test]
async fn the_key_lookup_answers_with_what_the_keys_found_or_threw() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let row = Row::node_server();
    insert(&db.pool, &db.project_id, &row).await?;
    let blocked_project = add_project(&db.pool).await?;
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE _id = $1::uuid"#)
        .bind(&blocked_project)
        .execute(&db.pool)
        .await?;
    insert(
        &db.pool,
        &blocked_project,
        &Row::of(&key_of(12), &node_secret()),
    )
    .await?;
    let unpaid_project = add_project(&db.pool).await?;
    insert(
        &db.pool,
        &unpaid_project,
        &Row::of(&key_of(13), &node_secret()),
    )
    .await?;
    let billing = Arc::new(Billing::default());
    billing.unpaid.lock().insert(unpaid_project);
    let clock = ManualClock::new();
    let keys = keys_on(
        &db.pool,
        &clock,
        Setup {
            billing,
            ..Setup::default()
        },
    );

    assert!(
        matches!(keys.lookup(SERVER).await, KeyLookupOutcome::Found(p) if p.ingestion_key_id == row.id)
    );
    assert_eq!(keys.lookup(&key_of(14)).await, KeyLookupOutcome::NotFound);
    assert_eq!(
        keys.lookup(&key_of(12)).await,
        KeyLookupOutcome::ProjectBlocked(PROJECT_BLOCKED_MESSAGE.into())
    );
    assert_eq!(
        keys.lookup(&key_of(13)).await,
        KeyLookupOutcome::PaymentRequired(PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.into())
    );
    db.pool.close().await;
    assert!(matches!(
        keys.lookup(&key_of(15)).await,
        KeyLookupOutcome::Unavailable(_)
    ));
    Ok(())
}

/// The OTLP routes over the keys on PostgreSQL.
fn otlp(
    dir: &tempfile::TempDir,
    pool: &PgPool,
    keys: Arc<PgIngestionKeys>,
) -> Result<axum::Router, Box<dyn std::error::Error>> {
    let wal = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
        WalConfig::new(dir.path().join("wal")),
    ))?);
    let resolver = Arc::new(TelemetryServiceResolver::new(
        Arc::new(PgTelemetryServiceStore::new(pool.clone())),
        Arc::new(LocalCacheBackend::new(100)),
    ));
    let service = Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: keys,
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
        wal_writer: wal,
        encryption_secret: node_secret(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        service_resolver: resolver,
    });
    Ok(build_otlp_http_router(service))
}

async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    key: Option<&str>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(key) = key {
        request = request.header(HEADER_ONEUPTIME_TOKEN, key);
    }
    let body = json!({ "resourceLogs": [{ "resource": { "attributes": [] }, "scopeLogs": [{ "logRecords": [{ "body": { "stringValue": "hi" } }] }] }] });
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body.to_string()))?)
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

#[tokio::test]
async fn the_otlp_routes_answer_a_missing_wrong_disabled_expired_and_right_key_as_node_does(
) -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let row = Row::node_server();
    insert(&db.pool, &db.project_id, &row).await?;
    insert(
        &db.pool,
        &db.project_id,
        &Row {
            enabled: false,
            ..Row::of(&key_of(16), &node_secret())
        },
    )
    .await?;
    insert(
        &db.pool,
        &db.project_id,
        &Row {
            expires_at: Some(Utc::now() - Span::minutes(1)),
            ..Row::of(&key_of(17), &node_secret())
        },
    )
    .await?;
    let blocked_project = add_project(&db.pool).await?;
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE _id = $1::uuid"#)
        .bind(&blocked_project)
        .execute(&db.pool)
        .await?;
    insert(
        &db.pool,
        &blocked_project,
        &Row::of(&key_of(18), &node_secret()),
    )
    .await?;
    let clock = ManualClock::new();
    let keys = Arc::new(keys_on(&db.pool, &clock, Setup::default()));
    let dir = tempfile::tempdir()?;
    let app = otlp(&dir, &db.pool, keys.clone())?;
    let logs = "/otlp/v1/logs";

    assert_eq!(
        send(&app, Method::POST, logs, None).await?,
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": MISSING_INGESTION_TOKEN_MESSAGE })
        )
    );
    for wrong in [key_of(19), "not-a-key".to_string()] {
        assert_eq!(
            send(&app, Method::POST, logs, Some(&wrong)).await?,
            (
                StatusCode::UNAUTHORIZED,
                json!({ "message": INVALID_INGESTION_TOKEN_MESSAGE })
            )
        );
    }
    assert_eq!(
        send(&app, Method::POST, logs, Some(&key_of(16))).await?,
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "message": DISABLED_INGESTION_KEY_MESSAGE })
        )
    );
    assert_eq!(
        send(&app, Method::POST, logs, Some(&key_of(17))).await?,
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": EXPIRED_INGESTION_KEY_MESSAGE })
        )
    );
    // What the key lookup throws is answered by Node's error handler: `{ error }`.
    assert_eq!(
        send(&app, Method::POST, logs, Some(&key_of(18))).await?,
        (
            StatusCode::FORBIDDEN,
            json!({ "error": PROJECT_BLOCKED_MESSAGE })
        )
    );
    let (status, _) = send(&app, Method::POST, logs, Some(SERVER)).await?;
    assert_eq!(status, StatusCode::OK);
    // The key's use is stamped once the request is taken.
    let stamped = async {
        loop {
            let (used,): (Option<DateTime<Utc>>,) = sqlx::query_as(
                r#"SELECT "lastUsedAt" FROM "TelemetryIngestionKey" WHERE _id = $1::uuid"#,
            )
            .bind(&row.id)
            .fetch_one(&db.pool)
            .await?;
            if used.is_some() {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), stamped).await??;

    // The validate route: Node's body for each, and `{ error }` for what is thrown.
    let validate = "/otlp/v1/validate";
    let (status, body) = send(&app, Method::GET, validate, Some(SERVER)).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["projectId"], json!(db.project_id));
    let (status, body) = send(&app, Method::GET, validate, Some(&key_of(19))).await?;
    assert_eq!(
        (status, &body["valid"]),
        (StatusCode::UNAUTHORIZED, &json!(false))
    );
    assert_eq!(
        send(&app, Method::GET, validate, Some(&key_of(18))).await?,
        (
            StatusCode::FORBIDDEN,
            json!({ "error": PROJECT_BLOCKED_MESSAGE })
        )
    );

    // A database that cannot be read: 503 with Retry-After so OTLP/HTTP exporters retry (#21746).
    db.pool.close().await;
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(logs)
                .header(HEADER_ONEUPTIME_TOKEN, key_of(20))
                .header("content-type", "application/json")
                .body(Body::from("{}"))?,
        )
        .await?;
    let status = resp.status();
    let retry_after = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body: Value =
        serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 65_536).await?)?;
    assert_eq!(
        (status, retry_after.as_deref(), body),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some("5"),
            json!({ "error": UNEXPLAINED_SERVER_ERROR_MESSAGE })
        )
    );
    assert!(keys.pool().is_closed());
    assert!(Arc::strong_count(&keys.clock()) >= 1);
    Ok(())
}

/// `#21746`: a key that was read before PostgreSQL went away continues via stale grace
/// even past the 60s positive TTL, while an unseen key gets 503 with `Retry-After: 5`.
#[tokio::test]
async fn active_key_continues_during_postgres_outage_while_unseen_key_returns_503() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let raw_key = key_of(21);
    let active = Row::of(&raw_key, &node_secret());
    insert(&db.pool, &db.project_id, &active).await?;
    let clock = ManualClock::new();
    let keys = keys_on(&db.pool, &clock, Setup::default());

    // First read (1s TTL) + second read (60s POSITIVE_TTL) populates stale_lookups.
    assert!(keys.resolve(&raw_key).await?.is_some());
    clock.advance(Duration::from_secs(2));
    assert!(keys.resolve(&raw_key).await?.is_some());

    // Advance past the 60s positive TTL and close PostgreSQL (simulating a >60s failover).
    clock.advance(Duration::from_secs(65));
    db.pool.close().await;

    // Active key continues seamlessly via stale grace.
    let stale_policy = keys.resolve(&raw_key).await?;
    assert_eq!(
        stale_policy.as_ref().map(|p| p.ingestion_key_id.as_str()),
        Some(active.id.as_str())
    );

    // Unseen key cannot be resolved and returns Unavailable (which maps to 503 + Retry-After: 5).
    assert!(matches!(
        keys.resolve(&key_of(22)).await,
        Err(IngestionKeyError::Unavailable(_))
    ));
    Ok(())
}

/// Soft-deleting a project immediately stops cached telemetry ingestion keys, active
/// `current_policy_by_id` sessions, and direct `ProjectAdmission::admit` checks once
/// `forget_project_admission` and key generation bumps run, even while `"TelemetryIngestionKey"`
/// still has `deletedAt IS NULL`.
#[tokio::test]
async fn soft_deleting_project_immediately_rejects_cached_ingestion_keys_and_admission(
) -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let row = Row::node_server();
    insert(&db.pool, &db.project_id, &row).await?;
    let clock = ManualClock::new();
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let keys = keys_on(
        &db.pool,
        &clock,
        Setup {
            cache: Some(cache),
            ..Setup::default()
        },
    );
    let admission = keys.admission();
    let digest = secret_digest(SERVER);

    // Warm both the key lookup cache, the current-state cache, and ProjectAdmission's cache.
    assert!(keys.resolve(SERVER).await?.is_some());
    assert!(keys.current_policy_by_id(&row.id, &digest).await?.is_some());
    assert!(!admission.is_project_blocked(&db.project_id).await?);
    admission.admit(&db.project_id).await?;

    // Soft-delete the project without deleting its child TelemetryIngestionKey row.
    sqlx::query(r#"UPDATE "Project" SET "deletedAt" = NOW() WHERE _id = $1::uuid"#)
        .bind(&db.project_id)
        .execute(&db.pool)
        .await?;

    // Evicting ProjectAdmission alone refuses even a still-cached key immediately (0s advance).
    forget_project_admission(&db.project_id);
    assert!(admission.is_project_blocked(&db.project_id).await?);
    assert_eq!(
        admission.admit(&db.project_id).await,
        Err(IngestionKeyError::ProjectBlocked(
            PROJECT_BLOCKED_MESSAGE.into()
        ))
    );
    assert_eq!(
        keys.resolve(SERVER).await,
        Err(IngestionKeyError::ProjectBlocked(
            PROJECT_BLOCKED_MESSAGE.into()
        ))
    );

    // Once the key's generation is also bumped, lookup and session checks return Ok(None).
    keys.forget_keys(std::slice::from_ref(&row.id)).await;
    assert!(keys.resolve(SERVER).await?.is_none());
    assert!(keys.current_policy_by_id(&row.id, &digest).await?.is_none());
    Ok(())
}
