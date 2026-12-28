//! The telemetry ingestion keys on PostgreSQL, read as Node's
//! `TelemetryIngestionKeyService` reads them, so a key works the same on
//! either release: the same rows, the same lookups, the same caches.
//!
//! A presented key is found by its lookup hash (`secretKeyHash`, the SHA-256
//! of `ENCRYPTION_SECRET` and the key, trimmed and lower-cased), under the
//! previous secret too while `ENCRYPTION_SECRET_PREVIOUS` is set, and held
//! to the stored key itself, decrypted, in constant time
//! (`DatabaseService.findOneByPresentedKey`). Until the installation records
//! that every key is protected at rest (`ProtectPresentedKeysAtRest`), a key
//! still stored as written is found by itself too.
//!
//! What a key resolves to is kept by the digest of the presented secret: a
//! secret no key has for ten seconds; a key's policy for a second after it
//! is first read here, then a minute, and only while the key's generation
//! (`telemetry-ingestion-key-generation`, shared on Valkey with every Node
//! and Rust process) is the one it was read under. A usable key's project is
//! held to Node's admission on every lookup: a blocked project is refused
//! (`ProjectBlockedException`), and so is one pay-as-you-go billing refuses
//! (`PaymentRequiredException`).

use crate::auth::{
    KeyLookup, KeyLookupOutcome, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
};
use crate::cache_generations::{CacheGenerations, SHARED_READ_TTL};
use crate::ttl_cache::{CacheClock, TtlCache};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, PubSubBackend};
use ou_crypto::{
    decrypt_with_rotation, encrypt, legacy_hash_bare, timing_safe_equal, ENCRYPTED_VALUE_PREFIX,
};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Weak};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::OnceCell;
use uuid::Uuid;

/// The namespace of the keys' generations (`TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE`).
pub const TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE: &str = "telemetry-ingestion-key-generation";
/// How long a key's generation is kept (`GENERATION_TTL_SECONDS`).
pub const KEY_GENERATION_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a key's policy is kept once read again under the same generation.
pub const POSITIVE_TTL: Duration = Duration::from_secs(60);
/// How long a secret no key has is remembered as no key's.
pub const NEGATIVE_TTL: Duration = Duration::from_secs(10);
/// How long a key's policy is kept after the first read of its secret here.
pub const FIRST_READ_TTL: Duration = SHARED_READ_TTL;
/// How long a key's current state is served before it is read again (`CURRENT_STATE_FRESH_MS`).
pub const CURRENT_STATE_FRESH: Duration = Duration::from_secs(5);
/// How long a key's current state is served while it cannot be read again.
pub const CURRENT_STATE_STALE_GRACE: Duration = POSITIVE_TTL;
/// How long a previously-read key policy and project standing continue to be
/// served while PostgreSQL is unreachable, unless invalidated by a generation
/// bump or explicit eviction (#21746).
pub const LOOKUP_STALE_GRACE: Duration = Duration::from_secs(15 * 60);
/// How often a key's `lastUsedAt` is written, at most, by one process.
pub const LAST_USED_THROTTLE: Duration = Duration::from_secs(5 * 60);
/// How long a process goes by what it found of the keys' protection at rest.
pub const PROTECTION_CHECK_TTL: Duration = Duration::from_secs(60);
/// How long a project's being blocked, or not, is kept (`BLOCKED_PROJECT_CACHE_TTL_MS`).
pub const BLOCKED_PROJECT_CACHE_TTL: Duration = Duration::from_secs(60);
/// The `DataMigrations` row recorded once every key stored as written is protected.
pub const PROTECTED_AT_REST_MARKER: &str = "ProtectPresentedKeysAtRest";

/// `ExceptionMessages.ProjectBlocked`.
pub const PROJECT_BLOCKED_MESSAGE: &str =
    "This project has been blocked. Please contact your administrator.";
/// `PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE`.
pub const PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE: &str = "Add a payment method in Project Settings > Billing and Invoices > Billing before using paid monitoring or telemetry. These features have usage charges even on the Free plan. Manual monitors remain free.";

const MAX_CACHED_LOOKUPS: usize = 10_000;
const MAX_LAST_USED_KEYS: usize = 5_000;

const EXECUTED_AT_SQL: &str = r#"SELECT MIN("executedAt") AS "executedAt" FROM "DataMigrations" WHERE "name" = $1 AND "executed" = true AND "deletedAt" IS NULL"#;
const PROJECT_BLOCKED_SQL: &str =
    r#"SELECT "isBlocked" FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL"#;
const MARK_USED_SQL: &str =
    r#"UPDATE "TelemetryIngestionKey" SET "lastUsedAt" = $1 WHERE _id = $2::uuid"#;

/// Every column a key's policy is built from, and its secret. Joined against `"Project"` so keys
/// belonging to a soft-deleted project are no longer resolved.
macro_rules! select_key {
    ($condition:literal) => {
        concat!(
            r#"SELECT k._id::text AS id, k."projectId"::text AS project_id, k."secretKey" AS secret_key, k."keyType" AS key_type, k."allowedOrigins" AS allowed_origins, k."pinnedServiceName" AS pinned_service_name, k."isEnabled" AS is_enabled, k."expiresAt" AS expires_at, k."requestsPerMinuteLimit" AS requests_per_minute_limit FROM "TelemetryIngestionKey" k INNER JOIN "Project" p ON p._id = k."projectId" AND p."deletedAt" IS NULL WHERE k."deletedAt" IS NULL AND "#,
            $condition,
            " LIMIT 1"
        )
    };
}

const BY_LOOKUP_HASH_SQL: &str = select_key!(r#"k."secretKeyHash" = $1"#);
const BY_KEY_AS_WRITTEN_SQL: &str =
    select_key!(r#"k."secretKey" = $1 AND k."secretKey" NOT LIKE 'U2FsdGVkX1%'"#);
const BY_ID_SQL: &str = select_key!("k._id = $1::uuid");

/// Why a key, or its project, cannot be used now.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IngestionKeyError {
    /// The project is blocked (`ProjectBlockedException`, 403).
    #[error("{0}")]
    ProjectBlocked(String),
    /// Pay-as-you-go billing refuses the project (`PaymentRequiredException`, 402).
    #[error("{0}")]
    PaymentRequired(String),
    /// PostgreSQL could not be read: an error nothing explains (500).
    #[error("{0}")]
    Unavailable(String),
}

impl From<sqlx::Error> for IngestionKeyError {
    fn from(err: sqlx::Error) -> Self {
        tracing::error!(error = %err, "a telemetry ingestion key could not be read");
        Self::Unavailable(err.to_string())
    }
}

/// The secrets Node's `DatabaseService` reads encrypted and hashed columns
/// under: `ENCRYPTION_SECRET`, and `ENCRYPTION_SECRET_PREVIOUS` during a
/// rotation.
#[derive(Clone)]
pub struct KeySecrets {
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
}

/// The secrets are never printed.
impl fmt::Debug for KeySecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeySecrets")
            .field(
                "has_previous_encryption_secret",
                &self.previous_encryption_secret.is_some(),
            )
            .finish_non_exhaustive()
    }
}

impl KeySecrets {
    /// The current secret, and the previous one unless it is empty or the
    /// current one (`PreviousEncryptionSecret.get`).
    pub fn new(encryption_secret: impl Into<String>, previous: Option<String>) -> Self {
        let encryption_secret = encryption_secret.into();
        let previous_encryption_secret =
            previous.filter(|previous| !previous.is_empty() && *previous != encryption_secret);
        Self {
            encryption_secret,
            previous_encryption_secret,
        }
    }

    /// An encrypted column's value as Node reads it: decrypted when it is
    /// ciphertext, as written when it is not; `None` when it cannot be decrypted.
    pub fn reveal(&self, stored: &str) -> Option<String> {
        if !stored.starts_with(ENCRYPTED_VALUE_PREFIX) {
            return Some(stored.to_string());
        }
        decrypt_with_rotation(
            stored,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
        .ok()
    }

    /// A new key's `secret` as its row holds it: encrypted, and the hash a presented key is
    /// looked up by. `PgService` stores every key so by itself; this is for a key written into a
    /// transaction of the caller's own.
    pub fn stored(&self, secret: &str) -> (String, String) {
        let (lookup_hash, _) = self.lookup_hashes(&normalize_key(secret));
        (encrypt(secret, &self.encryption_secret), lookup_hash)
    }

    /// A presented key's lookup hash under the current secret, and under the
    /// previous one when there is one (`PresentedKey.hash`, `hashUnder`).
    fn lookup_hashes(&self, normalized: &str) -> (String, Option<String>) {
        (
            legacy_hash_bare(normalized, &self.encryption_secret),
            self.previous_encryption_secret
                .as_deref()
                .map(|previous| legacy_hash_bare(normalized, previous)),
        )
    }

    /// Whether `stored`, read as Node reads it, is the key `normalized`
    /// (`PresentedKey.matches`), compared in constant time.
    fn holds(&self, normalized: &str, stored: &str) -> bool {
        let stored = self
            .reveal(stored)
            .map(|revealed| normalize_key(&revealed))
            .unwrap_or_default();
        let is_equal = timing_safe_equal(normalized, &stored);
        !normalized.is_empty() && !stored.is_empty() && is_equal
    }
}

/// A presented key as an `ObjectID` column compares it: trimmed and lower-cased.
fn normalize_key(key: &str) -> String {
    key.trim().to_lowercase()
}

/// Whether `value` is a UUID as Node's `ObjectID.isValidUUID` reads one.
pub fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// The lower-case hex SHA-256 of `value`.
fn sha256_hex(value: &str) -> String {
    ou_crypto::sha256_hex(value.as_bytes())
}

/// A secret's digest as Node's `SecretDigest.of` takes it: of the secret
/// trimmed and lower-cased.
pub fn secret_digest(secret: &str) -> String {
    sha256_hex(&normalize_key(secret))
}

/// Whether two secret digests are the same, in constant time (`SecretDigest.matches`).
pub fn secret_digests_match(digest: &str, other: &str) -> bool {
    digest.len() == other.len() && timing_safe_equal(digest, other)
}

/// Pay-as-you-go billing's admission of a project (`PayAsYouGoBillingService.requirePayAsYouGo`).
#[async_trait]
pub trait PayAsYouGo: Send + Sync + fmt::Debug {
    /// `Ok` when `project_id` may use paid telemetry now; else why not.
    async fn require(&self, project_id: &str) -> Result<(), IngestionKeyError>;
}

/// Billing turned off (`IsBillingEnabled` false): every project may, as Node's
/// `canUsePayAsYouGo` answers before it reads anything.
#[derive(Debug, Default, Clone, Copy)]
pub struct BillingDisabled;

#[async_trait]
impl PayAsYouGo for BillingDisabled {
    async fn require(&self, _project_id: &str) -> Result<(), IngestionKeyError> {
        Ok(())
    }
}

type BlockedProjectCache = Mutex<TtlCache<bool>>;

/// Live [`ProjectAdmission`] blocked-project caches in this process so blocking or deleting a
/// project evicts its cached admission decision immediately.
static ADMISSIONS_OF_THIS_PROCESS: LazyLock<Mutex<Vec<Weak<BlockedProjectCache>>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

/// Drops cached project-admission standing for `project_id` in every live [`ProjectAdmission`]
/// instance of this process (called when a project is blocked, unblocked, or deleted).
pub fn forget_project_admission(project_id: &str) {
    let key = project_id.to_ascii_lowercase();
    let caches: Vec<Arc<BlockedProjectCache>> = {
        let mut live = ADMISSIONS_OF_THIS_PROCESS.lock();
        let mut collected = Vec::new();
        live.retain(|weak| {
            if let Some(strong) = weak.upgrade() {
                collected.push(strong);
                true
            } else {
                false
            }
        });
        collected
    };
    for cache in caches {
        cache.lock().delete(&key);
    }
}

/// The admission every key, device credential and cloud stream is held to
/// on every use: a blocked or missing/deleted project is refused
/// (`ProjectService.isProjectBlocked`, kept a minute per project), then
/// pay-as-you-go billing is asked.
#[derive(Debug)]
pub struct ProjectAdmission {
    pool: PgPool,
    pay_as_you_go: Arc<dyn PayAsYouGo>,
    clock: Arc<dyn CacheClock>,
    blocked: Arc<BlockedProjectCache>,
    stale_blocked: Arc<BlockedProjectCache>,
}

impl ProjectAdmission {
    /// The admission on `pool`, with `pay_as_you_go`'s answer for billing.
    pub fn new(
        pool: PgPool,
        pay_as_you_go: Arc<dyn PayAsYouGo>,
        clock: Arc<dyn CacheClock>,
    ) -> Self {
        let blocked = Arc::new(Mutex::new(TtlCache::new(MAX_CACHED_LOOKUPS)));
        let stale_blocked = Arc::new(Mutex::new(TtlCache::new(MAX_CACHED_LOOKUPS)));
        let mut live = ADMISSIONS_OF_THIS_PROCESS.lock();
        live.retain(|weak| weak.strong_count() > 0);
        live.push(Arc::downgrade(&blocked));
        live.push(Arc::downgrade(&stale_blocked));
        drop(live);
        Self {
            pool,
            pay_as_you_go,
            clock,
            blocked,
            stale_blocked,
        }
    }

    /// Evicts any cached blocked/deleted standing for `project_id`.
    pub fn forget_project(&self, project_id: &str) {
        let key = project_id.to_ascii_lowercase();
        self.blocked.lock().delete(&key);
        self.stale_blocked.lock().delete(&key);
    }

    /// `Ok` when `project_id` may send telemetry now.
    pub async fn admit(&self, project_id: &str) -> Result<(), IngestionKeyError> {
        if self.is_project_blocked(project_id).await? {
            return Err(IngestionKeyError::ProjectBlocked(
                PROJECT_BLOCKED_MESSAGE.to_string(),
            ));
        }
        self.pay_as_you_go.require(project_id).await
    }

    /// Whether `project_id` is blocked or no longer present (deleted or invalid); fails closed so
    /// a missing or soft-deleted project is never admitted. When PostgreSQL cannot be reached,
    /// continues with the last-read standing within [`LOOKUP_STALE_GRACE`] (#21746).
    pub async fn is_project_blocked(&self, project_id: &str) -> Result<bool, IngestionKeyError> {
        let key = project_id.to_ascii_lowercase();
        let now = self.clock.now();
        if let Some(is_blocked) = self.blocked.lock().get(&key, now) {
            return Ok(is_blocked);
        }
        let is_blocked = match Uuid::parse_str(&key) {
            Ok(id) => match sqlx::query_scalar::<_, Option<bool>>(PROJECT_BLOCKED_SQL)
                .bind(id)
                .fetch_optional(&self.pool)
                .await
            {
                // Only a live, unblocked project row is admitted; blocked, missing, or
                // soft-deleted projects are refused.
                Ok(Some(Some(true)) | None) => true,
                Ok(Some(Some(false) | None)) => false,
                Err(err) => {
                    if let Some(stale) = self.stale_blocked.lock().get(&key, now) {
                        tracing::warn!(
                            error = %err,
                            project_id = %key,
                            "ProjectAdmission: PostgreSQL unreachable; serving last-read project standing"
                        );
                        self.blocked
                            .lock()
                            .set(&key, stale, CURRENT_STATE_FRESH, now);
                        return Ok(stale);
                    }
                    return Err(err.into());
                }
            },
            Err(_) => true,
        };
        let now = self.clock.now();
        self.blocked
            .lock()
            .set(&key, is_blocked, BLOCKED_PROJECT_CACHE_TTL, now);
        self.stale_blocked
            .lock()
            .set(&key, is_blocked, LOOKUP_STALE_GRACE, now);
        Ok(is_blocked)
    }
}

/// Reads that ask for the same thing together share one (Node's in-flight maps).
struct SingleFlight<T> {
    reads: Mutex<HashMap<String, Arc<OnceCell<T>>>>,
}

impl<T: Clone> SingleFlight<T> {
    fn new() -> Self {
        Self {
            reads: Mutex::new(HashMap::new()),
        }
    }

    async fn run<F, Fut>(&self, key: &str, read: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let cell = Arc::clone(self.reads.lock().entry(key.to_string()).or_default());
        let value = cell.get_or_init(read).await.clone();
        let mut reads = self.reads.lock();
        if reads.get(key).is_some_and(|kept| Arc::ptr_eq(kept, &cell)) {
            reads.remove(key);
        }
        value
    }
}

/// A key's policy as kept, with the generation it was read under.
#[derive(Debug, Clone)]
struct CachedLookup {
    policy: TelemetryIngestionKeyPolicy,
    generation: String,
}

/// A key as last read by its id, for a session that already holds it.
#[derive(Debug, Clone)]
struct CurrentState {
    // The key as read, or `None` when no key has the id: it was deleted.
    policy: Option<TelemetryIngestionKeyPolicy>,
    // A digest of the key's secret as read.
    secret_digest: Option<String>,
    read_at: Instant,
    read_again_at: Instant,
}

/// A key row: its policy, and its secret as stored.
struct KeyRow {
    policy: TelemetryIngestionKeyPolicy,
    secret_key: String,
}

#[derive(Debug)]
struct KeyCaches {
    // By the SHA-256 of the presented secret: its key, or `None` for no key.
    lookups: TtlCache<Option<CachedLookup>>,
    // Last-read key policy kept longer so active keys survive a brief PostgreSQL
    // outage while their generation stays unchanged (#21746).
    stale_lookups: TtlCache<CachedLookup>,
    // By the same digest: the id of the key the secret was last found to be.
    key_id_by_secret: TtlCache<String>,
    // By `<key id>|<generation>`.
    current: TtlCache<CurrentState>,
    // The keys whose `lastUsedAt` this process wrote lately.
    last_used: TtlCache<()>,
    // What was found of the keys' protection at rest, and when.
    protection: Option<(bool, Instant)>,
}

/// The telemetry ingestion keys on PostgreSQL.
pub struct PgIngestionKeys {
    pool: PgPool,
    secrets: KeySecrets,
    admission: Arc<ProjectAdmission>,
    generations: CacheGenerations,
    clock: Arc<dyn CacheClock>,
    caches: Mutex<KeyCaches>,
    lookup_reads: SingleFlight<Result<Option<TelemetryIngestionKeyPolicy>, IngestionKeyError>>,
    current_reads: SingleFlight<Result<CurrentState, IngestionKeyError>>,
    // Moves on with every change of a key this process makes.
    writes_seen: AtomicU64,
}

/// Neither the secrets nor what is kept is printed.
impl fmt::Debug for PgIngestionKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgIngestionKeys")
            .field("secrets", &self.secrets)
            .field("generations", &self.generations)
            .finish_non_exhaustive()
    }
}

impl PgIngestionKeys {
    /// The keys on `pool`, read under `secrets`, their generations shared on
    /// `cache` (Valkey) and announced on `pubsub`, every usable key's project
    /// held to `admission`.
    pub fn new(
        pool: PgPool,
        secrets: KeySecrets,
        cache: Option<Arc<dyn CacheBackend>>,
        pubsub: Option<Arc<dyn PubSubBackend>>,
        admission: Arc<ProjectAdmission>,
        clock: Arc<dyn CacheClock>,
    ) -> Self {
        Self {
            generations: CacheGenerations::new(
                TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE,
                "telemetry ingestion keys",
                KEY_GENERATION_TTL,
                cache,
                pubsub,
                Arc::clone(&clock),
            ),
            pool,
            secrets,
            admission,
            clock,
            caches: Mutex::new(KeyCaches {
                lookups: TtlCache::new(MAX_CACHED_LOOKUPS),
                stale_lookups: TtlCache::new(MAX_CACHED_LOOKUPS),
                key_id_by_secret: TtlCache::new(MAX_CACHED_LOOKUPS),
                current: TtlCache::new(MAX_CACHED_LOOKUPS),
                last_used: TtlCache::new(MAX_LAST_USED_KEYS),
                protection: None,
            }),
            lookup_reads: SingleFlight::new(),
            current_reads: SingleFlight::new(),
            writes_seen: AtomicU64::new(0),
        }
    }

    /// The admission the keys' projects are held to.
    pub fn admission(&self) -> Arc<ProjectAdmission> {
        Arc::clone(&self.admission)
    }

    /// The secrets the keys are read under.
    pub fn secrets(&self) -> &KeySecrets {
        &self.secrets
    }

    /// The pool the keys are read from.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// The clock what is kept goes by.
    pub fn clock(&self) -> Arc<dyn CacheClock> {
        Arc::clone(&self.clock)
    }

    /// The key `secret` is, enabled or not, or `None` when no key is it
    /// (`getPolicyFromSecretKey`). A usable key's project is held to the
    /// admission: blocked or unpaid, the key is refused with why.
    pub async fn resolve(
        &self,
        secret: &str,
    ) -> Result<Option<TelemetryIngestionKeyPolicy>, IngestionKeyError> {
        let cache_key = sha256_hex(secret);
        let cached = self.caches.lock().lookups.get(&cache_key, self.clock.now());
        let known_key_id = match cached {
            Some(None) => return Ok(None),
            Some(Some(lookup)) => {
                let key_id = lookup.policy.ingestion_key_id.to_ascii_lowercase();
                if self.generations.get(&key_id).await == lookup.generation {
                    return self.admit(lookup.policy).await.map(Some);
                }
                Some(key_id)
            }
            None => None,
        };
        if !is_uuid(secret) {
            self.caches
                .lock()
                .lookups
                .set(&cache_key, None, NEGATIVE_TTL, self.clock.now());
            return Ok(None);
        }
        match self.read_by_secret(&cache_key, secret, known_key_id).await {
            Ok(Some(policy)) => self.admit(policy).await.map(Some),
            Ok(None) => Ok(None),
            Err(IngestionKeyError::Unavailable(why)) => {
                let stale = self
                    .caches
                    .lock()
                    .stale_lookups
                    .get(&cache_key, self.clock.now());
                if let Some(stale) = stale {
                    let key_id = stale.policy.ingestion_key_id.to_ascii_lowercase();
                    if self.generations.get(&key_id).await == stale.generation {
                        tracing::warn!(
                            error = %why,
                            key_id = %key_id,
                            "TelemetryIngestionKeyService: PostgreSQL unreachable; continuing with last-read key policy"
                        );
                        self.caches.lock().lookups.set(
                            &cache_key,
                            Some(stale.clone()),
                            CURRENT_STATE_FRESH,
                            self.clock.now(),
                        );
                        return self.admit(stale.policy).await.map(Some);
                    }
                }
                Err(IngestionKeyError::Unavailable(why))
            }
            Err(err) => Err(err),
        }
    }

    /// The project and id of the key `secret` is, as its last read kept it: after a lookup that
    /// refused the key for its project's billing, the key that refusal is counted against (Node
    /// noted it on the exception, `noteTelemetryIngestRefusalKey`).
    pub fn refused_key_of(&self, secret: &str) -> Option<(String, String)> {
        let cached = self
            .caches
            .lock()
            .lookups
            .get(&sha256_hex(secret), self.clock.now())??;
        Some((cached.policy.project_id, cached.policy.ingestion_key_id))
    }

    /// A usable key's project held to the admission (`requireBillingForUsableKey`).
    async fn admit(
        &self,
        policy: TelemetryIngestionKeyPolicy,
    ) -> Result<TelemetryIngestionKeyPolicy, IngestionKeyError> {
        if policy.is_enabled && !policy.is_expired_at(Utc::now()) {
            self.admission.admit(&policy.project_id).await?;
        }
        Ok(policy)
    }

    async fn read_by_secret(
        &self,
        cache_key: &str,
        secret: &str,
        known_key_id: Option<String>,
    ) -> Result<Option<TelemetryIngestionKeyPolicy>, IngestionKeyError> {
        let known_key_id = known_key_id.or_else(|| {
            self.caches
                .lock()
                .key_id_by_secret
                .get(cache_key, self.clock.now())
        });
        let generation_before = match &known_key_id {
            Some(key_id) => Some(self.generations.get(key_id).await),
            None => None,
        };
        let read_key = format!(
            "{cache_key}|{}|{}",
            known_key_id.as_deref().unwrap_or(""),
            generation_before.as_deref().unwrap_or("")
        );
        self.lookup_reads
            .run(&read_key, || {
                self.find_by_secret(cache_key, secret, known_key_id, generation_before)
            })
            .await
    }

    async fn find_by_secret(
        &self,
        cache_key: &str,
        secret: &str,
        known_key_id: Option<String>,
        generation_before: Option<String>,
    ) -> Result<Option<TelemetryIngestionKeyPolicy>, IngestionKeyError> {
        let writes_seen_before = self.writes_seen.load(Ordering::SeqCst);
        let Some(row) = self.find_by_presented_key(secret).await? else {
            if self.writes_seen.load(Ordering::SeqCst) == writes_seen_before {
                self.caches
                    .lock()
                    .lookups
                    .set(cache_key, None, NEGATIVE_TTL, self.clock.now());
            }
            return Ok(None);
        };
        let policy = row.policy;
        let key_id = policy.ingestion_key_id.to_ascii_lowercase();
        self.caches.lock().key_id_by_secret.set(
            cache_key,
            key_id.clone(),
            KEY_GENERATION_TTL,
            self.clock.now(),
        );
        if let Some(generation) = generation_before {
            if known_key_id.as_deref() == Some(key_id.as_str()) {
                self.keep(cache_key, &policy, generation, POSITIVE_TTL);
                return Ok(Some(policy));
            }
        }
        // The first read of this secret here: kept briefly, then read again.
        let generation = self.generations.get(&key_id).await;
        if self.writes_seen.load(Ordering::SeqCst) == writes_seen_before {
            self.keep(cache_key, &policy, generation, FIRST_READ_TTL);
        }
        Ok(Some(policy))
    }

    fn keep(
        &self,
        cache_key: &str,
        policy: &TelemetryIngestionKeyPolicy,
        generation: String,
        ttl: Duration,
    ) {
        let lookup = CachedLookup {
            policy: policy.clone(),
            generation,
        };
        let now = self.clock.now();
        let mut caches = self.caches.lock();
        caches
            .lookups
            .set(cache_key, Some(lookup.clone()), ttl, now);
        caches
            .stale_lookups
            .set(cache_key, lookup, LOOKUP_STALE_GRACE, now);
    }

    /// The key row holding the presented key (`findOneByPresentedKey`).
    async fn find_by_presented_key(&self, presented: &str) -> Result<Option<KeyRow>, sqlx::Error> {
        let normalized = normalize_key(presented);
        let (hash, previous_hash) = self.secrets.lookup_hashes(&normalized);
        let mut found = self.key_row(BY_LOOKUP_HASH_SQL, &hash).await?;
        if let (None, Some(previous_hash)) = (&found, previous_hash) {
            found = self.key_row(BY_LOOKUP_HASH_SQL, &previous_hash).await?;
        }
        let mut matched = found.filter(|row| self.secrets.holds(&normalized, &row.secret_key));
        if matched.is_none() && self.may_hold_keys_as_written().await {
            matched = self
                .key_row(BY_KEY_AS_WRITTEN_SQL, &normalized)
                .await?
                .filter(|row| self.secrets.holds(&normalized, &row.secret_key));
        }
        Ok(matched)
    }

    async fn key_row(&self, sql: &str, value: &str) -> Result<Option<KeyRow>, sqlx::Error> {
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(value)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(key_row).transpose()
    }

    /// Whether a key may still be stored as written (`PresentedKeysAtRest.mayHoldKeysAsWritten`):
    /// until the installation records that every one is protected. A
    /// database that cannot say counts as yes.
    async fn may_hold_keys_as_written(&self) -> bool {
        let now = self.clock.now();
        if let Some((is_protected, checked_at)) = self.caches.lock().protection {
            if now.saturating_duration_since(checked_at) < PROTECTION_CHECK_TTL {
                return !is_protected;
            }
        }
        let is_protected = match sqlx::query_scalar::<_, Option<DateTime<Utc>>>(EXECUTED_AT_SQL)
            .bind(PROTECTED_AT_REST_MARKER)
            .fetch_one(&self.pool)
            .await
        {
            Ok(executed_at) => executed_at.is_some(),
            Err(err) => {
                tracing::error!(error = %err, "PresentedKeysAtRest: could not tell whether the keys presented to OneUptime are protected at rest yet; they are looked up as written too until it can");
                false
            }
        };
        self.caches.lock().protection = Some((is_protected, now));
        !is_protected
    }

    /// The key with `key_id` as it stands, when its secret's digest is still
    /// `secret_digest` (`getCurrentPolicyById`): for a session that holds a
    /// key already. Read again every five seconds; while it cannot be, what
    /// was read is served for up to a minute.
    pub async fn current_policy_by_id(
        &self,
        key_id: &str,
        secret_digest: &str,
    ) -> Result<Option<TelemetryIngestionKeyPolicy>, IngestionKeyError> {
        let state = self.current_state(key_id).await?;
        match (state.policy, state.secret_digest) {
            (Some(policy), Some(digest)) if secret_digests_match(&digest, secret_digest) => {
                Ok(Some(policy))
            }
            _ => Ok(None),
        }
    }

    async fn current_state(&self, key_id: &str) -> Result<CurrentState, IngestionKeyError> {
        let key_id = key_id.to_ascii_lowercase();
        let generation = self.generations.get(&key_id).await;
        let cache_key = format!("{key_id}|{generation}");
        let kept = self.caches.lock().current.get(&cache_key, self.clock.now());
        if let Some(kept) = &kept {
            if self.clock.now() < kept.read_again_at {
                return Ok(kept.clone());
            }
        }
        let read = self
            .current_reads
            .run(&cache_key, || self.read_current_state(&cache_key, &key_id))
            .await;
        let err = match read {
            Ok(state) => return Ok(state),
            Err(err) => err,
        };
        let now = self.clock.now();
        let Some(kept) = kept.filter(|kept| kept.read_at + CURRENT_STATE_STALE_GRACE > now) else {
            return Err(err);
        };
        let kept_for = (kept.read_at + CURRENT_STATE_STALE_GRACE).saturating_duration_since(now);
        let still_kept = CurrentState {
            read_again_at: now + CURRENT_STATE_FRESH,
            ..kept
        };
        self.caches
            .lock()
            .current
            .set(&cache_key, still_kept.clone(), kept_for, now);
        let message = format!(
            "TelemetryIngestionKeyService: could not read ingestion key {key_id} again; serving what was read {}s ago.",
            now.saturating_duration_since(still_kept.read_at).as_secs()
        );
        tracing::warn!("{message}");
        Ok(still_kept)
    }

    async fn read_current_state(
        &self,
        cache_key: &str,
        key_id: &str,
    ) -> Result<CurrentState, IngestionKeyError> {
        let row = match is_uuid(key_id) {
            true => self.key_row(BY_ID_SQL, key_id).await?,
            false => None,
        };
        let read_at = self.clock.now();
        let (policy, secret_digest) = match row {
            Some(row) => (
                Some(row.policy),
                self.secrets
                    .reveal(&row.secret_key)
                    .map(|s| secret_digest(&s)),
            ),
            None => (None, None),
        };
        let state = CurrentState {
            policy,
            secret_digest,
            read_at,
            read_again_at: read_at + CURRENT_STATE_FRESH,
        };
        self.caches.lock().current.set(
            cache_key,
            state.clone(),
            CURRENT_STATE_STALE_GRACE,
            read_at,
        );
        Ok(state)
    }

    /// The key with `key_id` and its secret, read now (`findOneById`, as
    /// Fivetran's signature check reads it): `None` when no key has the id.
    pub async fn key_by_id(
        &self,
        key_id: &str,
    ) -> Result<Option<(TelemetryIngestionKeyPolicy, String)>, IngestionKeyError> {
        if !is_uuid(key_id) {
            return Ok(None);
        }
        let row = self.key_row(BY_ID_SQL, key_id).await?;
        Ok(row.and_then(|row| {
            let secret = self.secrets.reveal(&row.secret_key)?;
            Some((row.policy, secret))
        }))
    }

    /// Writes `lastUsedAt` of the key with `key_id`, at most every five
    /// minutes per key (`markUsed`); a write that fails is logged, never
    /// told to the sender.
    pub async fn mark_used(&self, key_id: &str) {
        let now = self.clock.now();
        {
            let mut caches = self.caches.lock();
            if caches.last_used.get(key_id, now).is_some() {
                return;
            }
            caches.last_used.set(key_id, (), LAST_USED_THROTTLE, now);
        }
        if let Err(err) = sqlx::query(MARK_USED_SQL)
            .bind(Utc::now())
            .bind(key_id)
            .execute(&self.pool)
            .await
        {
            tracing::warn!(error = %err, "TelemetryIngestionKeyService: could not stamp lastUsedAt for ingestion key {key_id}");
        }
    }

    /// Forgets what was read of every key, and starts a new generation of
    /// each of `key_ids`, so every process reads them again: what Node's
    /// service does after a key is changed or deleted.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn forget_keys(&self, key_ids: &[String]) {
        {
            let mut caches = self.caches.lock();
            caches.lookups.clear();
            caches.stale_lookups.clear();
        }
        self.writes_seen.fetch_add(1, Ordering::SeqCst);
        let keys: Vec<String> = key_ids
            .iter()
            .map(|key_id| key_id.to_ascii_lowercase())
            .filter(|key_id| !key_id.is_empty())
            .collect();
        self.generations.bump(&keys).await;
    }
}

/// A key row's policy as Node builds it (`toCachedPolicy`), and its stored secret.
fn key_row(row: &PgRow) -> Result<KeyRow, sqlx::Error> {
    let key_type = match row.try_get::<Option<String>, _>("key_type")?.as_deref() {
        Some("Browser") => TelemetryIngestionKeyType::Browser,
        Some("Mobile") => TelemetryIngestionKeyType::Mobile,
        _ => TelemetryIngestionKeyType::Server,
    };
    let allowed_origins = match row.try_get::<Option<Value>, _>("allowed_origins")? {
        Some(Value::Array(entries)) => entries
            .into_iter()
            .filter_map(|entry| match entry {
                Value::String(origin) if !origin.trim().is_empty() => Some(origin),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let pinned_service_name = row
        .try_get::<Option<String>, _>("pinned_service_name")?
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    let requests_per_minute_limit = row
        .try_get::<Option<i32>, _>("requests_per_minute_limit")?
        .and_then(|limit| u64::try_from(limit).ok())
        .filter(|limit| *limit > 0);
    Ok(KeyRow {
        policy: TelemetryIngestionKeyPolicy {
            project_id: row.try_get("project_id")?,
            ingestion_key_id: row.try_get("id")?,
            key_type,
            is_enabled: row.try_get::<Option<bool>, _>("is_enabled")? != Some(false),
            expires_at: row.try_get("expires_at")?,
            allowed_origins,
            pinned_service_name,
            requests_per_minute_limit,
        },
        secret_key: row.try_get("secret_key")?,
    })
}

#[async_trait]
impl KeyLookup for PgIngestionKeys {
    async fn lookup(&self, token: &str) -> KeyLookupOutcome {
        match self.resolve(token).await {
            Ok(Some(policy)) => KeyLookupOutcome::Found(policy),
            Ok(None) => KeyLookupOutcome::NotFound,
            Err(IngestionKeyError::ProjectBlocked(message)) => {
                KeyLookupOutcome::ProjectBlocked(message)
            }
            Err(IngestionKeyError::PaymentRequired(message)) => {
                KeyLookupOutcome::PaymentRequired(message)
            }
            Err(IngestionKeyError::Unavailable(message)) => KeyLookupOutcome::Unavailable(message),
        }
    }

    async fn mark_used(&self, ingestion_key_id: &str) {
        PgIngestionKeys::mark_used(self, ingestion_key_id).await;
    }

    fn refused_key_of(&self, token: &str) -> Option<(String, String)> {
        PgIngestionKeys::refused_key_of(self, token)
    }
}

#[cfg(test)]
mod tests {
    use super::{KeySecrets, SingleFlight};
    use tokio::sync::Notify;

    /// A key is stored under the hash it is looked up by, and is the key that is found there.
    #[test]
    fn a_key_is_stored_as_it_is_looked_up() {
        let secrets = KeySecrets::new("today's", Some("yesterday's".to_string()));
        let (stored, lookup_hash) = secrets.stored(" 9F-3a ");
        assert_eq!(secrets.lookup_hashes("9f-3a").0, lookup_hash);
        assert!(secrets.holds("9f-3a", &stored));
        assert_eq!(secrets.reveal(&stored).as_deref(), Some(" 9F-3a "));
    }

    /// Two reads of one key that overlap share the first one's read. Whichever
    /// ends second finds the read already gone and leaves the map as it is, so
    /// a later read of the key that keeps its own entry is not ended by it.
    /// Driven on one task, so the overlap does not depend on timing.
    #[tokio::test]
    async fn reads_of_one_key_that_overlap_share_one_and_end_it_once() -> Result<(), String> {
        let flight = SingleFlight::<u32>::new();
        let release = Notify::new();
        let (first, second, ()) = tokio::join!(
            flight.run("key", || async {
                release.notified().await;
                1
            }),
            flight.run("key", || async { 2 }),
            async { release.notify_one() },
        );
        if (first, second) != (1, 1) {
            return Err(format!("the reads answered {first} and {second}"));
        }
        if !flight.reads.lock().is_empty() {
            return Err("a finished read is still kept".to_string());
        }
        Ok(())
    }
}
