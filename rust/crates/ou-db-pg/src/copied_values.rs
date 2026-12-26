//! The copy, in `ou_copied_values`, of what a server without Valkey counts and lists in its own
//! memory, with which its next process goes on (#17579). What must never be lost is not here but
//! in [`kept_values`](crate::kept_values), which is written before anything goes on.
//!
//! Beside the copy a server that stops leaves whatever else its memory holds (#17582), which the
//! next one takes once.

use std::time::Duration;

use ou_cache::{CacheError, CopiedKey, CopiedValue, ValkeyCacheBackend};
use sqlx::PgPool;

use crate::kept_values::{refused, CleanUps};
use crate::seal::Seal;

/// The longest key that always fits in a row of PostgreSQL's index, in bytes.
const LONGEST_KEY: usize = 2_000;

/// How the keys start under which a server leaves what no copy is kept of, a part under each. No
/// key that is copied starts so.
const LEFT_KEYS_START: &str = "left:";

const READ_SQL: &str = r#"
    SELECT "key", "value", extract(epoch FROM "expires_at" - now())::float8
    FROM "ou_copied_values" WHERE "expires_at" > now() AND NOT starts_with("key", $1)"#;

const READ_ONE_SQL: &str = r#"
    SELECT "key", "value", extract(epoch FROM "expires_at" - now())::float8
    FROM "ou_copied_values" WHERE "expires_at" > now() AND "key" = $1"#;

const FORGET_SQL: &str = r#"DELETE FROM "ou_copied_values" WHERE "key" = ANY($1)"#;

const CLEAN_UP_SQL: &str = r#"DELETE FROM "ou_copied_values" WHERE "expires_at" <= now()"#;

const WRITE_SQL: &str = r#"
    INSERT INTO "ou_copied_values" ("key", "value", "expires_at")
    SELECT copied."key", copied."value", now() + make_interval(secs => copied."seconds")
    FROM unnest($1::text[], $2::text[], $3::float8[]) AS copied ("key", "value", "seconds")
    ON CONFLICT ("key") DO UPDATE
    SET "value" = excluded."value", "expires_at" = excluded."expires_at""#;

const FORGET_LEFT_SQL: &str = r#"DELETE FROM "ou_copied_values" WHERE starts_with("key", $1)"#;

const TAKE_LEFT_SQL: &str = r#"
    DELETE FROM "ou_copied_values" WHERE starts_with("key", $1)
    RETURNING "value", extract(epoch FROM "expires_at" - now())::float8"#;

/// A row: its key, its value, and the seconds it has left.
type Copy = (String, String, f64);

/// Whether PostgreSQL can hold `key`. Some keys end with an id as a sender made it up.
fn can_be_held(key: &str) -> bool {
    key.len() <= LONGEST_KEY && !key.contains('\0')
}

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
    clean_ups: CleanUps,
}

impl PgCopiedValues {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            clean_ups: CleanUps::default(),
        }
    }

    /// What the process before this one copied.
    pub async fn read(&self) -> Result<Vec<CopiedKey>, sqlx::Error> {
        let copies = sqlx::query_as(READ_SQL)
            .bind(LEFT_KEYS_START)
            .fetch_all(&self.pool)
            .await?;
        Ok(copies.into_iter().map(copied_key).collect())
    }

    /// What it copied of `key`.
    pub async fn read_one(&self, key: &str) -> Result<Option<CopiedKey>, sqlx::Error> {
        let copy = sqlx::query_as(READ_ONE_SQL)
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        Ok(copy.map(copied_key))
    }

    /// Brings the copy of these keys up to date, and forgets what has expired when that is due.
    /// A key PostgreSQL cannot hold is left out: it must not keep the others from being copied.
    pub async fn write(&self, changed: &[CopiedKey]) -> Result<(), sqlx::Error> {
        if changed.is_empty() {
            return Ok(());
        }
        let (mut gone, mut keys) = (Vec::new(), Vec::new());
        let (mut texts, mut seconds) = (Vec::new(), Vec::new());
        for CopiedKey { key, value } in changed {
            if !can_be_held(key) {
                continue;
            }
            match value {
                Some(value) => {
                    keys.push(key.as_str());
                    texts.push(value.text.as_str());
                    seconds.push(value.left.as_secs_f64());
                }
                None => gone.push(key.as_str()),
            }
        }
        if self.clean_ups.are_due() {
            sqlx::query(CLEAN_UP_SQL).execute(&self.pool).await?;
        }
        if !gone.is_empty() {
            sqlx::query(FORGET_SQL)
                .bind(&gone)
                .execute(&self.pool)
                .await?;
        }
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

    /// Hands the copy, and what was left, over to `valkey`, which the server was given since: how
    /// many keys.
    pub async fn hand_over_to(
        &self,
        valkey: &ValkeyCacheBackend,
        seal: &Seal,
    ) -> Result<usize, CacheError> {
        let copied = self.read().await.map_err(refused)?;
        let left = self.take_what_was_left(seal).await.map_err(refused)?;
        let handed_over = valkey
            .take_over(copied.into_iter().chain(left).collect())
            .await?;
        sqlx::query(r#"DELETE FROM "ou_copied_values""#)
            .execute(&self.pool)
            .await
            .map_err(refused)?;
        Ok(handed_over)
    }

    /// Leaves `keys`, which no copy is kept of, to the next process as this one stops. They can
    /// be anything, also a secret, so they are written sealed, as the part `part` of all it leaves.
    pub async fn leave(
        &self,
        part: usize,
        keys: Vec<CopiedKey>,
        seal: &Seal,
    ) -> Result<(), sqlx::Error> {
        let rows = keys.into_iter().filter_map(|CopiedKey { key, value }| {
            let CopiedValue { text, left } = value?;
            Some((key, text, left.as_secs_f64()))
        });
        let rows: Vec<Copy> = rows.collect();
        if rows.is_empty() {
            return Ok(());
        }
        let text = serde_json::to_string(&rows).map_err(|err| sqlx::Error::Encode(err.into()))?;
        sqlx::query(WRITE_SQL)
            .bind([format!("{LEFT_KEYS_START}{part}")])
            .bind([seal.close(&text)])
            .bind([longest_left(&rows)])
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Forgets what an earlier process left.
    pub async fn forget_what_was_left(&self) -> Result<(), sqlx::Error> {
        sqlx::query(FORGET_LEFT_SQL)
            .bind(LEFT_KEYS_START)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// What the process before this one left as it stopped. It is gone from here then: a server
    /// that is killed later leaves nothing, and what this one left would be wrong by that time.
    pub async fn take_what_was_left(&self, seal: &Seal) -> Result<Vec<CopiedKey>, sqlx::Error> {
        let parts: Vec<(String, f64)> = sqlx::query_as(TAKE_LEFT_SQL)
            .bind(LEFT_KEYS_START)
            .fetch_all(&self.pool)
            .await?;
        let mut left = Vec::new();
        for (sealed, seconds_left) in parts {
            let rows = seal
                .open(&sealed)
                .and_then(|text| serde_json::from_str::<Vec<Copy>>(&text).ok());
            let Some(rows) = rows else {
                tracing::warn!(
                    "Some of what this server kept in its memory before its restart cannot be read, as after a change of ENCRYPTION_SECRET, so it is lost"
                );
                continue;
            };
            let since = longest_left(&rows) - seconds_left;
            let rows = rows.into_iter();
            left.extend(rows.map(|(key, text, seconds)| copied_key((key, text, seconds - since))));
        }
        Ok(left)
    }
}

/// The seconds the row has left that lasts longest.
fn longest_left(rows: &[Copy]) -> f64 {
    rows.iter()
        .map(|(.., seconds)| *seconds)
        .fold(0.0, f64::max)
}
