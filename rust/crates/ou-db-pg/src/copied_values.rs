//! The copy, in `ou_copied_values`, of what a server without Valkey counts and lists in its own
//! memory, with which its next process goes on (#17579). What must never be lost is not here but
//! in [`kept_values`](crate::kept_values), which is written before anything goes on.

use std::time::Duration;

use ou_cache::{CopiedKey, CopiedValue};
use sqlx::PgPool;

const READ_SQL: &str = r#"
    SELECT "key", "value", extract(epoch FROM "expires_at" - now())::float8
    FROM "ou_copied_values" WHERE "expires_at" > now()"#;

const READ_ONE_SQL: &str = r#"
    SELECT "key", "value", extract(epoch FROM "expires_at" - now())::float8
    FROM "ou_copied_values" WHERE "expires_at" > now() AND "key" = $1"#;

const FORGET_SQL: &str = r#"
    DELETE FROM "ou_copied_values" WHERE "key" = ANY($1) OR "expires_at" <= now()"#;

const WRITE_SQL: &str = r#"
    INSERT INTO "ou_copied_values" ("key", "value", "expires_at")
    SELECT copied."key", copied."value", now() + make_interval(secs => copied."seconds")
    FROM unnest($1::text[], $2::text[], $3::float8[]) AS copied ("key", "value", "seconds")
    ON CONFLICT ("key") DO UPDATE
    SET "value" = excluded."value", "expires_at" = excluded."expires_at""#;

/// A row: its key, its value, and the seconds it has left.
type Copy = (String, String, f64);

fn copied_key((key, text, seconds_left): Copy) -> CopiedKey {
    let left = Duration::try_from_secs_f64(seconds_left).unwrap_or_default();
    CopiedKey {
        key,
        value: Some(CopiedValue { text, left }),
    }
}

/// The copy in the database `pool` connects to.
#[derive(Debug, Clone)]
pub struct PgCopiedValues {
    pool: PgPool,
}

impl PgCopiedValues {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// What the process before this one left.
    pub async fn read(&self) -> Result<Vec<CopiedKey>, sqlx::Error> {
        let copies = sqlx::query_as(READ_SQL).fetch_all(&self.pool).await?;
        Ok(copies.into_iter().map(copied_key).collect())
    }

    /// What it left of `key`.
    pub async fn read_one(&self, key: &str) -> Result<Option<CopiedKey>, sqlx::Error> {
        let copy = sqlx::query_as(READ_ONE_SQL)
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        Ok(copy.map(copied_key))
    }

    /// Brings the copy of these keys up to date, and forgets what has expired.
    pub async fn write(&self, changed: &[CopiedKey]) -> Result<(), sqlx::Error> {
        if changed.is_empty() {
            return Ok(());
        }
        let (mut gone, mut keys) = (Vec::new(), Vec::new());
        let (mut texts, mut seconds) = (Vec::new(), Vec::new());
        for CopiedKey { key, value } in changed {
            match value {
                Some(value) => {
                    keys.push(key.as_str());
                    texts.push(value.text.as_str());
                    seconds.push(value.left.as_secs_f64());
                }
                None => gone.push(key.as_str()),
            }
        }
        sqlx::query(FORGET_SQL)
            .bind(&gone)
            .execute(&self.pool)
            .await?;
        if !keys.is_empty() {
            sqlx::query(WRITE_SQL)
                .bind(&keys)
                .bind(&texts)
                .bind(&seconds)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }
}
