//! Shared Valkey cache-generation bumping matching Node's `CacheGenerations.bump`.
//!
//! Node stores each generation token under `GlobalCache.formatKey(namespace, key)` (`"{namespace}-{key}"`)
//! with a TTL, and publishes `[namespace, key, token]` to `oneuptime:cache-generations:bump` so every
//! peer replica invalidates its in-memory copy immediately.

use crate::deps::HookCache;
use ou_cache::CacheBackend;
use serde_json::json;
use std::collections::BTreeSet;
use std::time::Duration;
use uuid::Uuid;

/// Valkey Pub/Sub channel matching `CacheGenerations.PUBSUB_CHANNEL`.
pub const CACHE_GENERATIONS_PUBSUB_CHANNEL: &str = "oneuptime:cache-generations:bump";

/// Default 24-hour TTL for cache generation tokens.
pub const DEFAULT_GENERATION_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Formats a `GlobalCache` key (`"{namespace}-{key}"`, or `key` when `namespace` is empty).
pub fn format_cache_key(namespace: &str, key: &str) -> String {
    if namespace.is_empty() {
        key.to_string()
    } else {
        format!("{namespace}-{key}")
    }
}

/// Writes a new cache generation token via [`CacheBackend`] when only a cache backend
/// (without Pub/Sub) is available. Errors are logged and swallowed.
pub async fn bump_cache_generation_backend(
    cache: &dyn CacheBackend,
    namespace: &str,
    key: &str,
    ttl: Duration,
) {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return;
    }
    let token = Uuid::new_v4().to_string();
    let full_key = format_cache_key(namespace, trimmed);
    if let Err(err) = cache.set(&full_key, token, ttl).await {
        tracing::warn!(
            namespace,
            key = trimmed,
            error = %err,
            "failed to write cache generation token"
        );
    }
}

/// Bumps one cache generation key in Valkey and announces the new token over Pub/Sub.
///
/// Errors are logged and swallowed so a cache hiccup never fails a committed database write.
pub async fn bump_cache_generation(
    cache: &dyn HookCache,
    namespace: &str,
    key: &str,
    ttl: Duration,
) {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return;
    }

    let token = Uuid::new_v4().to_string();
    let full_key = format_cache_key(namespace, trimmed);

    if let Err(err) = cache.set(&full_key, token.clone(), ttl).await {
        tracing::warn!(
            namespace,
            key = trimmed,
            error = %err,
            "failed to write cache generation token"
        );
    }

    let payload = json!([namespace, trimmed, token]).to_string();
    if let Err(err) = cache
        .publish(CACHE_GENERATIONS_PUBSUB_CHANNEL, payload)
        .await
    {
        tracing::warn!(
            namespace,
            key = trimmed,
            error = %err,
            "failed to publish cache generation bump"
        );
    }
}

/// Bumps a deduplicated set of cache generation keys in `namespace`.
pub async fn bump_cache_generations<I, S>(
    cache: &dyn HookCache,
    namespace: &str,
    keys: I,
    ttl: Duration,
) where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let unique: BTreeSet<String> = keys
        .into_iter()
        .map(|k| k.as_ref().trim().to_string())
        .filter(|k| !k.is_empty())
        .collect();

    for key in unique {
        bump_cache_generation(cache, namespace, &key, ttl).await;
    }
}
