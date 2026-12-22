//! Erased-token suppression cache (`SecurityUserErasedTokens.ts`, #10908).
//!
//! From the moment an erasure request is filed in a project, the user vault refuses its tokens
//! forever (both at ingest and at scan lookup). Cached per project for
//! [`ERASED_TOKENS_CACHE_TTL_MS`], failing closed (`None`) if Postgres cannot be read so no
//! erased person can ever be named during an outage.

use ou_security::log_parsers::scrubbed::is_current_scrub_hash_token;
use parking_lot::RwLock;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How long a process caches a project's erased tokens (`ERASED_TOKENS_CACHE_TTL_MS`, 60s).
pub const ERASED_TOKENS_CACHE_TTL_MS: i64 = 60 * 1000;

/// Cap on cached projects per process (`MAX_CACHED_PROJECTS`).
const MAX_CACHED_PROJECTS: usize = 5_000;

struct CachedEntry {
    tokens: HashSet<String>,
    expires_at: Instant,
}

static CACHE: LazyLock<RwLock<HashMap<Uuid, CachedEntry>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Drops a project's cached erased tokens (called when a new erasure request is created).
pub fn forget_project(project_id: Uuid) {
    CACHE.write().remove(&project_id);
}

/// Drops all cached erased tokens (for tests).
pub fn clear_cache() {
    CACHE.write().clear();
}

/// Reads all tokens across all non-deleted `SecurityUserErasureRequest` rows for `project_id`,
/// regardless of status (`getErasedTokensOfProject`).
pub async fn load_erased_tokens_from_pg(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<HashSet<String>, String> {
    let rows = sqlx::query(
        r#"SELECT "tokens"
           FROM "SecurityUserErasureRequest"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to read SecurityUserErasureRequest tokens: {e}"))?;

    let mut tokens = HashSet::new();
    for row in rows {
        let raw: Option<Value> = row.try_get("tokens").ok().flatten();
        if let Some(arr) = raw.and_then(|v| v.as_array().cloned()) {
            for item in arr {
                if let Some(tok) = item.as_str() {
                    if is_current_scrub_hash_token(tok) {
                        tokens.insert(tok.to_string());
                    }
                }
            }
        }
    }
    Ok(tokens)
}

/// Returns the erased tokens of `project_id`, or `None` if Postgres could not be read
/// (fail-closed: callers must refuse to name/write any token when `None` is returned).
pub async fn get_erased_tokens(pool: &PgPool, project_id: Uuid) -> Option<HashSet<String>> {
    let now = Instant::now();
    {
        let guard = CACHE.read();
        if let Some(entry) = guard.get(&project_id) {
            if entry.expires_at > now {
                return Some(entry.tokens.clone());
            }
        }
    }

    match load_erased_tokens_from_pg(pool, project_id).await {
        Ok(tokens) => {
            let ttl = Duration::from_millis(ERASED_TOKENS_CACHE_TTL_MS as u64);
            let mut guard = CACHE.write();
            if guard.len() >= MAX_CACHED_PROJECTS && !guard.contains_key(&project_id) {
                guard.retain(|_, entry| entry.expires_at > now);
                if guard.len() >= MAX_CACHED_PROJECTS {
                    guard.clear();
                }
            }
            guard.insert(
                project_id,
                CachedEntry {
                    tokens: tokens.clone(),
                    expires_at: now + ttl,
                },
            );
            Some(tokens)
        }
        Err(error) => {
            tracing::warn!(
                %project_id,
                %error,
                "SecurityUserErasedTokens: could not read erased tokens; refusing to name users (fail closed)"
            );
            None
        }
    }
}
