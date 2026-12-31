//! The stores over the tables Node's release keeps: `PgCoreStore` reads and
//! writes the rows Node's services read and write, the same columns and JSON
//! shapes, so either release serves what the other wrote.
//!
//! A record field Node keeps nowhere in its tables (a project's invoices,
//! which are Stripe's, say) is answered with what a new record holds
//! (`ProjectRecord::new`, `UserRecord::new`) and is not written: each area's
//! module says which.

mod channels;
mod github_app;
mod global_config;
mod monitors;
mod network;
mod projects;
mod settings;
mod users;

pub(crate) use global_config::{alert_destinations_to_stored_json, parse_alert_destinations_json};
pub(crate) use network::SITE_IS_UNUSED;
pub use projects::{
    hidden_products_of, onboarding_state_json, onboarding_state_of, visible_products_of,
    ALWAYS_SHOWN_PRODUCTS, PRODUCT_KEYS,
};
pub use users::{
    API_KEY_WITHOUT_END_MS, REAUTHENTICATION_FAILED_REASON, SIGNED_IN_WITHOUT_SSO_REASON,
    SIGN_IN_SETTINGS_CLEARED_REASON,
};

use crate::shown_image_access::build_pg_service;
use crate::DomainError;
use chrono::{DateTime, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    find_table, AccessChangeAnnouncer, AuditEmitter, DbError, PgService, PostgresErrorTranslator,
    RehashOnUse,
};
use ou_schema_ir::PgTableDescriptor;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use uuid::Uuid;

/// What a caller is told when the database cannot be read or written: the
/// words ou-auth's identity store answers with.
pub const STORE_UNAVAILABLE_MESSAGE: &str =
    "Your request could not be completed right now. Please try again in a few minutes.";

/// What a caller is told when a row names one that does not exist (a team
/// member of a project that is gone, say): Postgres refuses it by its
/// foreign key, as it refuses Node's.
pub const REFERS_TO_NOTHING_MESSAGE: &str = "A record this one refers to does not exist.";

/// What a write that names a row by anything but a UUID is refused with: no
/// row of Node's has such an ID.
pub const NOT_A_UUID_MESSAGE: &str = "Every ID a record names must be a UUID.";

/// What a caller is told when PostgreSQL refuses unwriteable data (such as a
/// NUL byte in text or JSONB, or another SQLSTATE class `22` / `54000`
/// refusal): never leaks raw driver text to callers, while returning `400` so
/// retry loops do not replay an unwriteable write.
pub const UNWRITEABLE_DATA_MESSAGE: &str = "The request contains data that cannot be stored.";

/// Postgres's `foreign_key_violation`.
const FOREIGN_KEY_VIOLATION: &str = "23503";

/// The actor type Node records on a row OneUptime itself wrote.
const SYSTEM_ACTOR: &str = "System";

/// Projects, teams, users, the server's settings, notification channels,
/// files and domains, monitors and the network inventory, kept in Node's
/// tables: every area of a `CoreStore`.
#[derive(Clone)]
pub struct PgCoreStore {
    pool: PgPool,
    /// Where an audited change is recorded: none in the Community Edition,
    /// which records no audit log, as Node's does not.
    audit: Option<Arc<dyn AuditEmitter>>,
    /// How many audited changes this store has recorded.
    audited: Arc<AtomicU64>,
    /// The secret Node encrypts some columns at rest with (a webhook's
    /// address, say): none, and those read as empty.
    encryption_secret: Option<Arc<str>>,
    /// The secret those columns were encrypted with before
    /// `ENCRYPTION_SECRET` was rotated (`ENCRYPTION_SECRET_PREVIOUS`), read
    /// too while the rotation is under way.
    previous_encryption_secret: Option<Arc<str>>,
    /// The environment the server runs with, which some of its settings are
    /// set by: none, and the process's is read.
    env: Option<Arc<EnvSource>>,
    /// The process's `RehashOnUse`, which takes a password that was right
    /// off those still to hash again while `ENCRYPTION_SECRET` is rotated:
    /// none, and none is taken off.
    rehash_on_use: Option<Arc<RehashOnUse>>,
    /// Where the sessions this store ends are announced to every server
    /// (Node's `RealtimeAccessChanges`): none, and none is announced.
    access_changes: Option<Arc<dyn AccessChangeAnnouncer>>,
    /// The server's records, which tell open pages of a monitor this store
    /// puts in another status, and workflows too of what the GitHub App
    /// changes: none, and nobody is told.
    records: Option<Arc<PgService>>,
    /// Shared cache (Valkey) where GitHub connect states are kept across
    /// replicas with TTL. When `None`, falls back to the in-process map below.
    cache: Option<Arc<dyn CacheBackend>>,
    /// Atomic cache view (`GETDEL`) paired with `cache` when the backend
    /// supports single-use atomic consumption.
    atomic_cache: Option<Arc<dyn AtomicCacheBackend>>,
    /// Optional ClickHouse client for log sessions & Meraki appliance traffic (`#14156`, `#14157`).
    clickhouse: Option<Arc<ClickHouseClient>>,
}

impl std::fmt::Debug for PgCoreStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgCoreStore").finish_non_exhaustive()
    }
}

impl PgCoreStore {
    /// The store over the database `pool` connects to, which `oneuptime
    /// migrate` (or Node's own migrations) set up.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            audit: None,
            audited: Arc::new(AtomicU64::new(0)),
            encryption_secret: None,
            previous_encryption_secret: None,
            env: None,
            rehash_on_use: None,
            access_changes: None,
            records: None,
            cache: None,
            atomic_cache: None,
            clickhouse: None,
        }
    }

    /// This store, keeping GitHub connect states in `cache` (Valkey) with TTL
    /// so every replica sees states started on any other.
    #[must_use]
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.cache = Some(cache);
        self.atomic_cache = None;
        self
    }

    /// This store, keeping GitHub connect states in `cache` (Valkey) with TTL
    /// and consuming each state atomically (`GETDEL`) so a state can be spent
    /// at most once across replicas; when `cache` is Valkey, the probes it
    /// lists carry the status the probe ingest writes there (`#14074`).
    #[must_use]
    pub fn with_atomic_cache<C>(mut self, cache: Arc<C>) -> Self
    where
        C: CacheBackend + AtomicCacheBackend + 'static,
    {
        let backend: Arc<dyn CacheBackend> = Arc::clone(&cache) as Arc<dyn CacheBackend>;
        let atomic: Arc<dyn AtomicCacheBackend> = cache;
        self.cache = Some(backend);
        self.atomic_cache = Some(atomic);
        self
    }

    /// This store, reading what Node encrypts at rest with `secret`: the
    /// server's `ENCRYPTION_SECRET`, as Node's is.
    #[must_use]
    pub fn with_encryption_secret(mut self, secret: &str) -> Self {
        self.encryption_secret = Some(Arc::from(secret));
        self
    }

    /// This store, reading as well what was encrypted at rest with `secret`
    /// before `ENCRYPTION_SECRET` was rotated (`ENCRYPTION_SECRET_PREVIOUS`),
    /// as Node's `Encryption.decrypt` reads it while a rotation is under
    /// way: a value either secret wrote is read with the one that wrote it.
    /// None, an empty secret or the current one itself reads as before.
    #[must_use]
    pub fn with_previous_encryption_secret(mut self, secret: Option<&str>) -> Self {
        self.previous_encryption_secret = secret.filter(|s| !s.is_empty()).map(Arc::from);
        self
    }

    /// This store, reading the settings the environment sets from `env`, the
    /// one the server runs with.
    #[must_use]
    pub fn with_env(mut self, env: &EnvSource) -> Self {
        self.env = Some(Arc::new(env.clone()));
        self
    }

    /// The environment, with the secrets this store reads by.
    pub(super) fn env(&self) -> EnvSource {
        let mut env = match &self.env {
            Some(env) => env.as_ref().clone(),
            None => EnvSource::from_process_env().unwrap_or_default(),
        };
        for (name, secret) in [
            ("ENCRYPTION_SECRET", &self.encryption_secret),
            (
                "ENCRYPTION_SECRET_PREVIOUS",
                &self.previous_encryption_secret,
            ),
        ] {
            if let Some(secret) = secret {
                env.set(name, secret.as_ref());
            }
        }
        env
    }

    /// This store, taking a password that was right off those still to hash
    /// again while `ENCRYPTION_SECRET` is rotated, through `rehash`: the
    /// process's one, which everything that checks a credential shares, as
    /// Node's `RehashOnUse` is one per process.
    #[must_use]
    pub fn with_rehash_on_use(mut self, rehash: Arc<RehashOnUse>) -> Self {
        self.rehash_on_use = Some(rehash);
        self
    }

    /// This store, announcing each session it ends to every server through
    /// `announcer`, as Node's `UserSessionService` announces it
    /// (`endSessionsEverywhere`).
    #[must_use]
    pub fn with_access_changes(mut self, announcer: Arc<dyn AccessChangeAnnouncer>) -> Self {
        self.access_changes = Some(announcer);
        self
    }

    /// This store, writing through `records`, the server's own, what the GitHub
    /// App changes and that a domain was verified, and telling through them who
    /// follows a monitor it puts in another status, as every other write of a
    /// record tells them.
    #[must_use]
    pub fn with_records(mut self, records: Arc<PgService>) -> Self {
        self.records = Some(records);
        self
    }

    /// This store, recording audited changes (a packet capture downloaded or
    /// asked to stop) through `emitter`, as an edition with an audit log does.
    #[must_use]
    pub fn with_audit_emitter(mut self, emitter: Arc<dyn AuditEmitter>) -> Self {
        self.audit = Some(emitter);
        self
    }

    /// Attaches a ClickHouse client for log session & Meraki appliance queries.
    #[must_use]
    pub fn with_clickhouse(mut self, clickhouse: Arc<ClickHouseClient>) -> Self {
        self.clickhouse = Some(clickhouse);
        self
    }

    /// The pool this store reads and writes through.
    pub const fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// A value kept encrypted at rest, read with this store's secret, or with
    /// the previous one while it is rotated (Node's `DatabaseService.decrypt`),
    /// and as it is where it was stored before its column was kept encrypted;
    /// empty when there is no secret to read it with.
    pub(super) fn read_stored(&self, stored: &str) -> String {
        ou_crypto::read_stored_value(
            stored,
            self.encryption_secret.as_deref().unwrap_or_default(),
            self.previous_encryption_secret.as_deref(),
        )
        .unwrap_or_else(|| {
            tracing::warn!("ou-domain-core could not decrypt a value kept encrypted at rest.");
            String::new()
        })
    }

    /// Encrypts `value` for an encrypted column using this store's current
    /// encryption secret, preserving empty or already-encrypted values.
    pub(super) fn encrypt_stored(&self, value: &str) -> String {
        if value.is_empty() || value.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX) {
            return value.to_string();
        }
        match self.encryption_secret.as_deref().filter(|s| !s.is_empty()) {
            Some(secret) => ou_crypto::encrypt(value, secret),
            None => value.to_string(),
        }
    }

    /// The server's records; without them, as in a test, the same tables and nothing that
    /// follows a write.
    fn written_through(&self) -> Arc<PgService> {
        self.records.clone().unwrap_or_else(|| {
            Arc::new(build_pg_service(
                self.pool(),
                self.encryption_secret.as_deref().unwrap_or_default(),
                self.previous_encryption_secret.as_deref(),
                false,
            ))
        })
    }
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DomainError> {
    find_table(name).ok_or_else(|| DomainError::Internal(format!("There is no table {name}.")))
}

/// A write through the server's records that failed, as the caller hears of it.
fn not_written(error: DbError) -> DomainError {
    match error {
        DbError::DatabaseRefusal(_) => {
            tracing::warn!(%error, "ou-domain-core rejected unwriteable record write");
            DomainError::BadData(UNWRITEABLE_DATA_MESSAGE.to_string())
        }
        DbError::Database(_) => {
            tracing::warn!(%error, "ou-domain-core could not write a record");
            DomainError::ServiceUnavailable(STORE_UNAVAILABLE_MESSAGE.to_string())
        }
        translated => DomainError::from(translated),
    }
}

/// The UUID `text` names; `None` when it names none, as no row's ID can be.
fn id_of(text: &str) -> Option<Uuid> {
    Uuid::parse_str(text.trim()).ok()
}

/// The UUID `text` names, for a write: refused when it names none.
fn required_id(text: &str) -> Result<Uuid, DomainError> {
    id_of(text).ok_or_else(|| DomainError::BadData(NOT_A_UUID_MESSAGE.to_string()))
}

/// The UUID `text` names, `None` for none or an empty one; refused when it
/// names something else.
fn optional_id(text: Option<&str>) -> Result<Option<Uuid>, DomainError> {
    text.and_then(nonempty).map(required_id).transpose()
}

/// The UUIDs `ids` name, for a write: refused when one names none.
fn required_ids(ids: &[String]) -> Result<Vec<Uuid>, DomainError> {
    ids.iter().map(|id| required_id(id)).collect()
}

/// The column a write left empty that the table requires (`not_null_violation`).
fn required_column(err: &sqlx::Error) -> Option<String> {
    let err = err.as_database_error()?;
    if err.code().as_deref() != Some("23502") {
        return None;
    }
    err.try_downcast_ref::<sqlx::postgres::PgDatabaseError>()?
        .column()
        .map(str::to_string)
}

/// A statement that failed, as the caller hears of it: translates PostgreSQL constraint,
/// invalid-input, length, and query-timeout SQLSTATEs into actionable errors; anything else
/// reports that the database could not be reached right now.
fn failed(err: sqlx::Error) -> DomainError {
    if err
        .as_database_error()
        .and_then(|e| e.code())
        .is_some_and(|code| code == FOREIGN_KEY_VIOLATION)
    {
        return DomainError::BadData(REFERS_TO_NOTHING_MESSAGE.to_string());
    }
    if let Some(column) = required_column(&err) {
        return DomainError::BadData(format!(
            "{column} is required. Fill in {column}, then try again."
        ));
    }
    match PostgresErrorTranslator::translate_sqlx(&err, None) {
        DbError::DatabaseRefusal(_) => {
            tracing::warn!(error = %err, "ou-domain-core rejected unwriteable data exception.");
            DomainError::BadData(UNWRITEABLE_DATA_MESSAGE.to_string())
        }
        DbError::Database(_) => {
            tracing::warn!(error = %err, "ou-domain-core could not read or write its database.");
            DomainError::ServiceUnavailable(STORE_UNAVAILABLE_MESSAGE.to_string())
        }
        translated => DomainError::from(translated),
    }
}

/// `ms` (milliseconds since the epoch) as a timestamp column holds it.
fn at(ms: i64) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(ms)
}

/// A nullable timestamp column, in milliseconds since the epoch.
fn ms_of(row: &PgRow, column: &str) -> Result<Option<i64>, sqlx::Error> {
    Ok(row
        .try_get::<Option<DateTime<Utc>>, _>(column)?
        .map(|t| t.timestamp_millis()))
}

/// A nullable boolean column, false when it holds nothing.
fn flag(row: &PgRow, column: &str) -> Result<bool, sqlx::Error> {
    Ok(row.try_get::<Option<bool>, _>(column)?.unwrap_or(false))
}

/// A nullable text column, empty when it holds nothing.
fn text(row: &PgRow, column: &str) -> Result<String, sqlx::Error> {
    Ok(row
        .try_get::<Option<String>, _>(column)?
        .unwrap_or_default())
}

/// A nullable UUID column, as the records keep IDs: lowercase text.
fn uuid_text(row: &PgRow, column: &str) -> Result<Option<String>, sqlx::Error> {
    Ok(row
        .try_get::<Option<Uuid>, _>(column)?
        .map(|id| id.to_string()))
}

/// `value` for an `integer` column, refused when the column cannot hold it.
fn int4(value: i64, what: &str) -> Result<i32, DomainError> {
    i32::try_from(value).map_err(|_| DomainError::BadData(format!("{what} is out of range.")))
}

/// `value` for an `integer` column of a count, refused when the column
/// cannot hold it.
fn count4(value: u64, what: &str) -> Result<i32, DomainError> {
    i32::try_from(value).map_err(|_| DomainError::BadData(format!("{what} is out of range.")))
}

/// An `integer` column holding a count or a number of days, never below zero.
fn unsigned(row: &PgRow, column: &str) -> Result<u64, sqlx::Error> {
    let value = row.try_get::<Option<i32>, _>(column)?.unwrap_or(0);
    Ok(u64::try_from(value).unwrap_or(0))
}

/// `Some(value)`, or `None` for an empty one, as Node leaves a blank column null.
fn nonempty(value: &str) -> Option<&str> {
    (!value.is_empty()).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_out_of_an_integer_columns_range_are_refused() {
        assert_eq!(int4(-5, "x").ok(), Some(-5));
        assert!(
            matches!(int4(i64::MAX, "The balance"), Err(DomainError::BadData(m)) if m == "The balance is out of range.")
        );
        assert_eq!(count4(7, "x").ok(), Some(7));
        assert!(count4(u64::MAX, "x").is_err());
        assert_eq!(nonempty(""), None);
        assert_eq!(nonempty("a"), Some("a"));
        assert!(id_of("nope").is_none());
        assert!(at(0).is_some());
        assert!(
            matches!(required_id("nope"), Err(DomainError::BadData(m)) if m == NOT_A_UUID_MESSAGE)
        );
        assert_eq!(optional_id(None).ok(), Some(None));
        assert_eq!(optional_id(Some("")).ok(), Some(None));
        assert!(optional_id(Some("nope")).is_err());
        assert!(required_ids(&["nope".to_string()]).is_err());
    }

    #[test]
    fn not_written_and_failed_preserve_refusals_and_keep_outages_503() {
        assert!(matches!(
            not_written(DbError::BadData("invalid".into())),
            DomainError::BadData(ref m) if m == "invalid"
        ));
        assert!(matches!(
            not_written(DbError::QueryTimeout("Database query timed out.".into())),
            DomainError::QueryTimeout(_)
        ));
        assert!(matches!(
            not_written(DbError::DatabaseRefusal(
                "unsupported Unicode escape sequence".into()
            )),
            DomainError::BadData(ref m) if m == UNWRITEABLE_DATA_MESSAGE
        ));
        assert!(matches!(
            not_written(DbError::Database("boom".into())),
            DomainError::ServiceUnavailable(ref m) if m == STORE_UNAVAILABLE_MESSAGE
        ));
        assert!(matches!(
            failed(sqlx::Error::PoolTimedOut),
            DomainError::ServiceUnavailable(ref m) if m == STORE_UNAVAILABLE_MESSAGE
        ));
    }

    #[tokio::test]
    async fn failed_translates_not_null_unique_invalid_uuid_and_timeout(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let bad_uuid = sqlx::query("SELECT $1::uuid")
            .bind("not-a-uuid")
            .execute(&pool)
            .await
            .err()
            .ok_or("expected 22P02")?;
        assert!(matches!(failed(bad_uuid), DomainError::BadData(_)));

        let bad_nul_jsonb = sqlx::query(r#"SELECT '{"a":"\u0000"}'::jsonb"#)
            .execute(&pool)
            .await
            .err()
            .ok_or("expected 22P05")?;
        assert!(matches!(
            failed(bad_nul_jsonb),
            DomainError::BadData(ref m) if m == UNWRITEABLE_DATA_MESSAGE
        ));

        let nn_err = sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, NULL, 'core-nn', 1, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await
        .err()
        .ok_or("expected 23502")?;
        assert!(matches!(
            failed(nn_err),
            DomainError::BadData(ref m) if m.contains("name is required")
        ));

        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL statement_timeout = '10ms'")
            .execute(&mut *tx)
            .await?;
        let timeout_err = sqlx::query("SELECT pg_sleep(0.2)")
            .execute(&mut *tx)
            .await
            .err()
            .ok_or("expected 57014")?;
        assert!(matches!(failed(timeout_err), DomainError::QueryTimeout(_)));
        Ok(())
    }
}
