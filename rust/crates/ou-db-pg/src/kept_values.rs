//! What a server without Valkey keeps in PostgreSQL and not in its memory, in `ou_kept_values`:
//! what the next server needs when this one is killed, such as the pages that were under way
//! (#17552). A value has the key and the form it would have in Valkey. None of them is a secret.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError};
use parking_lot::Mutex;
use sqlx::PgPool;

/// How often the values whose time is over are deleted at most.
const CLEAN_UP_EVERY: Duration = Duration::from_secs(60 * 60);

/// How many values are handed over to a Valkey from one read.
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
    FROM "ou_kept_values" WHERE "expires_at" > now() ORDER BY "key" LIMIT $1"#;

/// A statement that failed says so: "nothing is kept" would leave a page unfinished.
fn refused(err: sqlx::Error) -> CacheError {
    CacheError::Backend(format!("PostgreSQL: {err}"))
}

/// The values a server without Valkey keeps in its database.
#[derive(Debug, Clone)]
pub struct PgKeptValues {
    pool: PgPool,
    cleaned_up_at: Arc<Mutex<Option<Instant>>>,
}

impl PgKeptValues {
    /// Those of the database `pool` connects to.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            cleaned_up_at: Arc::new(Mutex::new(None)),
        }
    }

    /// Hands them all over to `valkey`, which the server was given since they were written: how
    /// many. What Valkey holds under the key of one already is newer, and stays.
    pub async fn hand_over_to(&self, valkey: &dyn AtomicCacheBackend) -> Result<u64, CacheError> {
        let mut handed_over = 0;
        loop {
            let kept: Vec<(String, String, f64)> = sqlx::query_as(KEPT_SQL)
                .bind(HANDED_OVER_AT_ONCE)
                .fetch_all(&self.pool)
                .await
                .map_err(refused)?;
            if kept.is_empty() {
                return Ok(handed_over);
            }
            for (key, value, seconds_left) in kept {
                let left = Duration::try_from_secs_f64(seconds_left).unwrap_or_default();
                let left = left.max(Duration::from_millis(1));
                valkey.set_if_absent(&key, value.clone(), left).await?;
                self.delete_if_value(&key, &value).await?;
                handed_over += 1;
            }
        }
    }

    async fn write(
        &self,
        sql: &'static str,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        let written = sqlx::query(sql)
            .bind(key)
            .bind(value)
            .bind(ttl.as_secs_f64())
            .execute(&self.pool)
            .await
            .map_err(refused)?;
        self.clean_up().await;
        Ok(written.rows_affected() > 0)
    }

    /// Deletes the values whose time is over, at the first write and once an hour from then on.
    async fn clean_up(&self) {
        {
            let mut cleaned_up_at = self.cleaned_up_at.lock();
            if cleaned_up_at.is_some_and(|at| at.elapsed() < CLEAN_UP_EVERY) {
                return;
            }
            *cleaned_up_at = Some(Instant::now());
        }
        let deleted = sqlx::query(r#"DELETE FROM "ou_kept_values" WHERE "expires_at" <= now()"#)
            .execute(&self.pool)
            .await;
        if let Err(err) = deleted {
            tracing::debug!(error = %err, "Could not delete the kept values whose time is over");
        }
    }
}

#[async_trait]
impl CacheBackend for PgKeptValues {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        sqlx::query_scalar(READ_SQL)
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(refused)
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        self.write(WRITE_SQL, key, &value, ttl).await.map(|_| ())
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        sqlx::query(r#"DELETE FROM "ou_kept_values" WHERE "key" = $1"#)
            .bind(key)
            .execute(&self.pool)
            .await
            .map(|_| ())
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
        self.write(WRITE_IF_ABSENT_SQL, key, &value, ttl).await
    }

    async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
        sqlx::query_scalar(TAKE_SQL)
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(refused)
    }

    async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError> {
        sqlx::query(DELETE_IF_VALUE_SQL)
            .bind(key)
            .bind(expected)
            .execute(&self.pool)
            .await
            .map(|deleted| deleted.rows_affected() > 0)
            .map_err(refused)
    }
}
