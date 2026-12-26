//! What a server keeps in PostgreSQL and not in its cache, be that its own memory or a Valkey
//! (#18722): what the next server needs when this one is killed, such as the pages that were under
//! way (#17552) and the recorded sessions that were erased (#17582). A value has the key and the
//! form it would have in Valkey, in `ou_kept_values`, and is sealed where it holds a secret. The
//! members of a set are in `ou_kept_members`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ou_cache::{is_in_namespace, AtomicCacheBackend, CacheBackend, CacheError, KeptSets};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::seal::Seal;

/// How often the rows whose time is over are deleted at most.
const CLEAN_UP_EVERY: Duration = Duration::from_secs(60 * 60);

const READ_SQL: &str = r#"
    SELECT "value" FROM "ou_kept_values" WHERE "key" = $1 AND "expires_at" > now()"#;

const IS_KEPT_SQL: &str = r#"
    SELECT EXISTS (
        SELECT 1 FROM "ou_kept_values" WHERE "key" = $1 AND "expires_at" > now()
    )"#;

const WRITE_SQL: &str = r#"
    INSERT INTO "ou_kept_values" ("key", "value", "expires_at")
    VALUES ($1, $2, now() + make_interval(secs => $3))
    ON CONFLICT ("key") DO UPDATE
    SET "value" = excluded."value", "expires_at" = excluded."expires_at""#;

const WRITE_IF_ABSENT_SQL: &str = r#"
    INSERT INTO "ou_kept_values" AS kept ("key", "value", "expires_at")
    VALUES ($1, $2, now() + make_interval(secs => $3))
    ON CONFLICT ("key") DO UPDATE
    SET "value" = excluded."value", "expires_at" = excluded."expires_at"
    WHERE kept."expires_at" <= now()"#;

/// Two servers may find the same value in the Valkey at once. What one of them has taken over, and
/// has used up since, the other does not write again: which value it was is remembered for a while.
///
/// The values of one namespace last as long from when they were written, so of two under one key
/// the one that lasts longer was written later.
const TAKE_OVER_SQL: &str = r#"
    WITH taken AS (
        INSERT INTO "ou_kept_values" AS mark ("key", "value", "expires_at")
        VALUES ('taken-over:' || $1, $4, now() + interval '10 minutes')
        ON CONFLICT ("key") DO UPDATE
        SET "value" = excluded."value", "expires_at" = excluded."expires_at"
        WHERE mark."value" <> excluded."value" OR mark."expires_at" <= now()
        RETURNING "key"
    )
    INSERT INTO "ou_kept_values" AS kept ("key", "value", "expires_at")
    SELECT $1, $2, now() + make_interval(secs => $3) FROM taken
    ON CONFLICT ("key") DO UPDATE
    SET "value" = excluded."value", "expires_at" = excluded."expires_at"
    WHERE kept."expires_at" < excluded."expires_at""#;

const TAKE_SQL: &str = r#"
    DELETE FROM "ou_kept_values" WHERE "key" = $1 AND "expires_at" > now() RETURNING "value""#;

const DELETE_IF_VALUE_SQL: &str = r#"
    DELETE FROM "ou_kept_values" WHERE "key" = $1 AND "value" = $2 AND "expires_at" > now()"#;

/// One that is there stays for as long as it did at least.
const ADD_MEMBERS_SQL: &str = r#"
    INSERT INTO "ou_kept_members" AS kept ("key", "member", "expires_at")
    SELECT $1, added."member", now() + make_interval(secs => $3)
    FROM (SELECT DISTINCT unnest($2::text[]) AS "member") AS added
    ON CONFLICT ("key", "member") DO UPDATE
    SET "expires_at" = GREATEST(kept."expires_at", excluded."expires_at")"#;

const HAS_MEMBER_SQL: &str = r#"
    SELECT EXISTS (
        SELECT 1 FROM "ou_kept_members"
        WHERE "key" = $1 AND "member" = $2 AND "expires_at" > now()
    )"#;

const MEMBERS_SQL: &str = r#"
    SELECT "member" FROM "ou_kept_members" WHERE "key" = $1 AND "expires_at" > now()"#;

const REMOVE_MEMBERS_SQL: &str = r#"
    DELETE FROM "ou_kept_members" WHERE "key" = $1 AND "member" = ANY($2)"#;

/// A statement that failed says so: "nothing is kept" would leave a page unfinished.
pub(crate) fn refused(err: sqlx::Error) -> CacheError {
    CacheError::Backend(format!("PostgreSQL: {err}"))
}

/// `text` as PostgreSQL can hold it: a text there has no zero character, which an id that a
/// browser made up may have.
fn holdable(text: &str) -> String {
    text.replace('\0', "\u{2400}")
}

/// When a table's rows whose time is over are deleted: at the first write, and once an hour from
/// then on.
#[derive(Debug, Clone, Default)]
pub(crate) struct CleanUps(Arc<Mutex<Option<Instant>>>);

impl CleanUps {
    /// Whether they are due, which they are once.
    pub(crate) fn are_due(&self) -> bool {
        let mut last = self.0.lock();
        let are_due = last.is_none_or(|last| last.elapsed() >= CLEAN_UP_EVERY);
        if are_due {
            *last = Some(Instant::now());
        }
        are_due
    }
}

/// The values a server keeps in its database.
#[derive(Debug, Clone)]
pub struct PgKeptValues {
    pool: PgPool,
    /// What seals the values of some namespaces.
    sealed: Option<(Seal, &'static [&'static str])>,
    clean_ups: CleanUps,
}

impl PgKeptValues {
    /// Those of the database `pool` connects to.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            sealed: None,
            clean_ups: CleanUps::default(),
        }
    }

    /// The same, but the values of `namespaces` hold secrets, so they are kept sealed.
    pub fn sealing(self, seal: Seal, namespaces: &'static [&'static str]) -> Self {
        Self {
            sealed: Some((seal, namespaces)),
            ..self
        }
    }

    /// What seals the value at `key`, if it is one of those that hold secrets.
    fn seal_of(&self, key: &str) -> Option<&Seal> {
        let (seal, namespaces) = self.sealed.as_ref()?;
        let holds_a_secret = namespaces
            .iter()
            .any(|namespace| is_in_namespace(key, namespace));
        holds_a_secret.then_some(seal)
    }

    /// The value at `key` that is kept as `stored`.
    fn opened(&self, key: &str, stored: String) -> Result<String, CacheError> {
        let Some(seal) = self.seal_of(key) else {
            return Ok(stored);
        };
        seal.open(&stored).ok_or_else(|| {
            CacheError::Backend(format!(
                "{key} was encrypted with another ENCRYPTION_SECRET"
            ))
        })
    }

    /// Takes over a value that a Valkey holds, where it has `left` to last. One that is here and
    /// was written later stays. Whoever reads it there once more, before it is deleted there, may
    /// take it over again: that changes nothing here.
    pub async fn take_over(
        &self,
        key: &str,
        value: &str,
        left: Duration,
    ) -> Result<(), CacheError> {
        let value = holdable(value);
        let digest = hex::encode(Sha256::digest(&value));
        sqlx::query(TAKE_OVER_SQL)
            .bind(key)
            .bind(self.stored(key, value))
            .bind(left.as_secs_f64())
            .bind(digest)
            .execute(&self.pool)
            .await
            .map_err(refused)?;
        self.clean_up().await;
        Ok(())
    }

    /// As what `value` is kept at `key`.
    fn stored(&self, key: &str, value: String) -> String {
        match self.seal_of(key) {
            Some(seal) => seal.close(&value),
            None => value,
        }
    }

    /// Deletes the value at `key` while it is kept as `stored`: whether it was.
    async fn delete_stored(&self, key: &str, stored: &str) -> Result<bool, CacheError> {
        sqlx::query(DELETE_IF_VALUE_SQL)
            .bind(key)
            .bind(stored)
            .execute(&self.pool)
            .await
            .map(|deleted| deleted.rows_affected() > 0)
            .map_err(refused)
    }

    async fn write(
        &self,
        sql: &'static str,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        let written = sqlx::query(sql)
            .bind(key)
            .bind(self.stored(key, value))
            .bind(ttl.as_secs_f64())
            .execute(&self.pool)
            .await
            .map_err(refused)?;
        self.clean_up().await;
        Ok(written.rows_affected() > 0)
    }

    /// Deletes what is over, when that is due.
    async fn clean_up(&self) {
        if !self.clean_ups.are_due() {
            return;
        }
        for sql in [
            r#"DELETE FROM "ou_kept_values" WHERE "expires_at" <= now()"#,
            r#"DELETE FROM "ou_kept_members" WHERE "expires_at" <= now()"#,
        ] {
            if let Err(err) = sqlx::query(sql).execute(&self.pool).await {
                tracing::debug!(error = %err, "Could not delete the kept values whose time is over");
            }
        }
    }
}

#[async_trait]
impl CacheBackend for PgKeptValues {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        let stored: Option<String> = sqlx::query_scalar(READ_SQL)
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(refused)?;
        stored.map(|stored| self.opened(key, stored)).transpose()
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        self.write(WRITE_SQL, key, value, ttl).await.map(|_| ())
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        for sql in [
            r#"DELETE FROM "ou_kept_values" WHERE "key" = $1"#,
            r#"DELETE FROM "ou_kept_members" WHERE "key" = $1"#,
        ] {
            sqlx::query(sql)
                .bind(key)
                .execute(&self.pool)
                .await
                .map_err(refused)?;
        }
        Ok(())
    }
}

/// Each member is kept for its own time, where Valkey keeps a whole set until the time of the
/// member that was added last is over.
#[async_trait]
impl KeptSets for PgKeptValues {
    async fn add_members(
        &self,
        key: &str,
        members: &[String],
        ttl: Duration,
    ) -> Result<(), CacheError> {
        let members: Vec<String> = members.iter().map(|member| holdable(member)).collect();
        sqlx::query(ADD_MEMBERS_SQL)
            .bind(key)
            .bind(members)
            .bind(ttl.as_secs_f64())
            .execute(&self.pool)
            .await
            .map_err(refused)?;
        self.clean_up().await;
        Ok(())
    }

    async fn has_member(&self, key: &str, member: &str) -> Result<bool, CacheError> {
        sqlx::query_scalar(HAS_MEMBER_SQL)
            .bind(key)
            .bind(holdable(member))
            .fetch_one(&self.pool)
            .await
            .map_err(refused)
    }

    async fn remove_members(&self, key: &str, members: &[String]) -> Result<(), CacheError> {
        let members: Vec<String> = members.iter().map(|member| holdable(member)).collect();
        sqlx::query(REMOVE_MEMBERS_SQL)
            .bind(key)
            .bind(members)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(refused)
    }

    async fn members(&self, key: &str) -> Result<Vec<String>, CacheError> {
        sqlx::query_scalar(MEMBERS_SQL)
            .bind(key)
            .fetch_all(&self.pool)
            .await
            .map_err(refused)
    }
}

/// What is kept here is not counted on: the counting answers that it is not supported.
#[async_trait]
impl AtomicCacheBackend for PgKeptValues {
    async fn set_if_absent(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        // Most that ask find one there, which takes no lock on it.
        let is_kept: bool = sqlx::query_scalar(IS_KEPT_SQL)
            .bind(key)
            .fetch_one(&self.pool)
            .await
            .map_err(refused)?;
        if is_kept {
            return Ok(false);
        }
        self.write(WRITE_IF_ABSENT_SQL, key, value, ttl).await
    }

    async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
        let stored: Option<String> = sqlx::query_scalar(TAKE_SQL)
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(refused)?;
        stored.map(|stored| self.opened(key, stored)).transpose()
    }

    async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError> {
        if self.seal_of(key).is_none() {
            return self.delete_stored(key, expected).await;
        }
        // Sealed twice, one text is two values: what is there is compared once it is opened.
        let stored: Option<String> = sqlx::query_scalar(READ_SQL)
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(refused)?;
        match stored {
            Some(stored) if self.opened(key, stored.clone())? == expected => {
                self.delete_stored(key, &stored).await
            }
            _ => Ok(false),
        }
    }
}
