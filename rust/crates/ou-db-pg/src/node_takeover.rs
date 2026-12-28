//! What a database says of the Node.js release of OneUptime that used it before this server did.

use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;

/// The mark in `DataMigrations` that this server read the queues the Node.js release kept in
/// Valkey. The table's own migrations have no `:` in their names.
pub const NODE_QUEUES_READ: &str = "NodeQueues:Read";

/// The mark in it that this server moved here what the Node.js release kept in Valkey alone and
/// this one keeps in PostgreSQL (#18722).
pub const NODE_CACHE_MOVED: &str = "NodeCache:Moved";

/// How long after the update it is said that nobody read them.
const SAID_FOR: Duration = Duration::days(3);

/// When this server took the database over from a Node.js release; `None` for one it made itself.
///
/// It writes the settings of a database it makes, and notes the migrations that would have, in
/// one transaction, so the two are of the same time. A Node.js release wrote them one after the
/// other.
///
/// # Errors
///
/// When the database cannot be read.
pub async fn taken_over_at(pool: &PgPool) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT MIN(m."appliedAt") FROM public.ou_schema_migrations m
           WHERE NOT EXISTS (
               SELECT 1 FROM "GlobalConfig" g
               JOIN "DataMigrations" d ON d."createdAt" = g."createdAt"
           )"#,
    )
    .fetch_one(pool)
    .await
}

/// Whether the mark `name` was set in `DataMigrations`.
///
/// # Errors
///
/// When the database cannot be read.
pub async fn is_marked(pool: &PgPool, name: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "DataMigrations"
               WHERE "name" = $1 AND "executed" = TRUE AND "deletedAt" IS NULL
           )"#,
    )
    .bind(name)
    .fetch_one(pool)
    .await
}

/// What the Valkey of that release may still hold that this server has not read: `values`, which it
/// kept there alone, and `queues`, for three days. While there is something, that Valkey is not to
/// be turned off (#18704).
///
/// # Errors
///
/// When the database cannot be read.
pub async fn left_in_valkey(pool: &PgPool) -> Result<Vec<&'static str>, sqlx::Error> {
    if taken_over_at(pool).await?.is_none() {
        return Ok(Vec::new());
    }
    let mut left = Vec::new();
    if !is_marked(pool, NODE_CACHE_MOVED).await? {
        left.push("values");
    }
    if queues_unread_since(pool).await?.is_some() {
        left.push("queues");
    }
    Ok(left)
}

/// [`taken_over_at`], for three days, while nobody has read the queues of that release since.
///
/// # Errors
///
/// When the database cannot be read.
pub async fn queues_unread_since(pool: &PgPool) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    if is_marked(pool, NODE_QUEUES_READ).await? {
        return Ok(None);
    }
    let since = taken_over_at(pool).await?;
    Ok(since.filter(|at| Utc::now() - *at < SAID_FOR))
}
