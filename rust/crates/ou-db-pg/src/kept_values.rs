//! What a server without Valkey keeps in PostgreSQL and not in its memory: what the next server
//! needs when this one is killed, such as the pages that were under way (#17552) and the recorded
//! sessions that were erased (#17582). A value has the key and the form it would have in Valkey,
//! in `ou_kept_values`, and is sealed where it holds a secret. The members of a set are in
//! `ou_kept_members`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ou_cache::{
    is_in_namespace, AtomicCacheBackend, CacheBackend, CacheError, CacheStructures, KeptSets,
};
use parking_lot::Mutex;
use sqlx::PgPool;

use crate::seal::Seal;

/// How often the rows whose time is over are deleted at most.
const CLEAN_UP_EVERY: Duration = Duration::from_secs(60 * 60);

/// How many values, or members of sets, are handed over to a Valkey from one read.
const HANDED_OVER_AT_ONCE: i64 = 500;

const READ_SQL: &str = r#"
    SELECT "value" FROM "ou_kept_values" WHERE "key" = $1 AND "expires_at" > now()"#;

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

const TAKE_SQL: &str = r#"
    DELETE FROM "ou_kept_values" WHERE "key" = $1 AND "expires_at" > now() RETURNING "value""#;

const DELETE_IF_VALUE_SQL: &str = r#"
    DELETE FROM "ou_kept_values" WHERE "key" = $1 AND "value" = $2 AND "expires_at" > now()"#;

const KEPT_SQL: &str = r#"
    SELECT "key", "value", extract(epoch FROM "expires_at" - now())::float8
    FROM "ou_kept_values" WHERE "expires_at" > now() AND "key" > $1 ORDER BY "key" LIMIT $2"#;

/// The members of one set after the other, those that stay longest last.
const KEPT_MEMBERS_SQL: &str = r#"
    SELECT "key", "member", extract(epoch FROM "expires_at" - now())::float8
    FROM "ou_kept_members" WHERE "expires_at" > now() ORDER BY "key", "expires_at" LIMIT $1"#;

const ADD_MEMBERS_SQL: &str = r#"
    INSERT INTO "ou_kept_members" ("key", "member", "expires_at")
    SELECT $1, added."member", now() + make_interval(secs => $3)
    FROM (SELECT DISTINCT unnest($2::text[]) AS "member") AS added
    ON CONFLICT ("key", "member") DO UPDATE SET "expires_at" = excluded."expires_at""#;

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

/// `member` as PostgreSQL can hold it: a text there has no zero character, which an id that a
/// browser made up may have.
fn holdable(member: &str) -> String {
    member.replace('\0', "\u{2400}")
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

/// The time a row has left, of which PostgreSQL said the seconds.
fn time_left(seconds: f64) -> Duration {
    let left = Duration::try_from_secs_f64(seconds).unwrap_or_default();
    left.max(Duration::from_millis(1))
}

/// The values a server without Valkey keeps in its database.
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

    /// Hands them all over to `valkey`, which the server was given since they were written: how
    /// many. What Valkey holds under the key of one already is newer, and stays.
    pub async fn hand_over_to<C>(&self, valkey: &C) -> Result<u64, CacheError>
    where
        C: CacheBackend + AtomicCacheBackend,
    {
        let (mut handed_over, mut after) = (0, String::new());
        loop {
            let kept: Vec<(String, String, f64)> = sqlx::query_as(KEPT_SQL)
                .bind(&after)
                .bind(HANDED_OVER_AT_ONCE)
                .fetch_all(&self.pool)
                .await
                .map_err(refused)?;
            let Some((last, ..)) = kept.last() else {
                break;
            };
            after.clone_from(last);
            for (key, stored, seconds_left) in kept {
                let value = match self.opened(&key, stored.clone()) {
                    Ok(value) => value,
                    Err(error) => {
                        tracing::warn!(%error, "A value kept in PostgreSQL cannot be handed over to Valkey");
                        continue;
                    }
                };
                valkey
                    .set_if_absent(&key, value, time_left(seconds_left))
                    .await?;
                self.delete_stored(&key, &stored).await?;
                handed_over += 1;
            }
        }
        Ok(handed_over + self.hand_sets_over_to(valkey).await?)
    }

    /// Hands over the sets: how many members. A set stays there as long as its last member would
    /// have here.
    async fn hand_sets_over_to<C: CacheBackend>(&self, valkey: &C) -> Result<u64, CacheError> {
        let mut handed_over = 0;
        loop {
            let kept: Vec<(String, String, f64)> = sqlx::query_as(KEPT_MEMBERS_SQL)
                .bind(HANDED_OVER_AT_ONCE)
                .fetch_all(&self.pool)
                .await
                .map_err(refused)?;
            if kept.is_empty() {
                return Ok(handed_over);
            }
            for set in kept.chunk_by(|(one, ..), (next, ..)| one == next) {
                let Some((key, _, seconds_left)) = set.last() else {
                    continue;
                };
                let members: Vec<String> =
                    set.iter().map(|(_, member, _)| member.clone()).collect();
                valkey
                    .set_add_all_with_expiry(key, &members, time_left(*seconds_left))
                    .await?;
                self.remove_members(key, &members).await?;
                handed_over += members.len() as u64;
            }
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
        let stored = match self.seal_of(key) {
            Some(seal) => seal.close(&value),
            None => value,
        };
        let written = sqlx::query(sql)
            .bind(key)
            .bind(stored)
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
