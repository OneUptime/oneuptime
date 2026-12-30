//! Hooks for `ApiKey` (Node's `ApiKeyService`).
//!
//! - Generates a random UUIDv4 key on create (`HashedApiKey.generate`, unless `is_root` supplies a
//!   pre-hashed digest), stores its keyed SHA-256 hex digest (`legacy_hash_bare(normalized,
//!   ENCRYPTION_SECRET)`) in `apiKey` and its last 4 characters in `apiKeyHint` (stamped in
//!   `on_create_permitted` so non-root creates pass column ACLs), and returns the raw UUIDv4 key
//!   once on `on_create_success`.
//! - Strips `apiKey` from `select` and returned rows for non-root callers.
//! - Rejects non-root direct writes to `apiKey` and `apiKeyHint` (`NotAuthorized`), and validates
//!   root writes to `apiKey`/`apiKeyHint` (`BadData`).
//! - Invalidates API key cache entries via `deps.cache` on update and delete.

use crate::cache_generations::{bump_cache_generation, DEFAULT_GENERATION_TTL};
use crate::deps::HookCache;
use async_trait::async_trait;
use ou_crypto::legacy_hash_bare;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, FindBy, HookContext, ModelHooks, OnCreate, OnDelete,
    OnFind, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{Map, Value};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// Refusal message when a non-root caller attempts to write `apiKey` or `apiKeyHint` directly.
pub const API_KEY_WRITTEN_HERE_MESSAGE: &str = "An API key cannot be set through the API. Reset it on its page under Project Settings > Advanced > API Keys, or with POST /api-key/:id/reset-key, which answers the new key once.";

/// Valkey generation namespace bumped when an `ApiKey` is mutated or deleted.
pub const API_KEY_CACHE_GENERATION_NAMESPACE: &str = "api-key-cache-generation";

/// Model hooks for `ApiKey`.
#[derive(Clone, Default)]
pub struct ApiKeyHooks {
    cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for ApiKeyHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiKeyHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl ApiKeyHooks {
    /// Creates `ApiKeyHooks` backed by optional Valkey `cache` for invalidation.
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self { cache }
    }

    async fn invalidate_keys(&self, rows: &[(String, Option<String>)], ids: &[Uuid]) {
        let Some(cache) = self.cache.as_deref() else {
            return;
        };
        // First, as a changed key counts no more from here on, whatever Valkey answers.
        bump_cache_generation(
            cache,
            API_KEY_CACHE_GENERATION_NAMESPACE,
            "all",
            DEFAULT_GENERATION_TTL,
        )
        .await;

        for id in ids {
            let key = format!("api-key:{id}");
            if let Err(err) = cache.delete(&key).await {
                tracing::warn!(key, error = %err, "failed to delete api key cache entry by id");
            }
        }

        for (id, hash) in rows {
            let id_key = format!("api-key:{id}");
            if let Err(err) = cache.delete(&id_key).await {
                tracing::warn!(key = id_key, error = %err, "failed to delete api key cache entry");
            }
            if let Some(digest) = hash {
                let hash_key = format!("api-key:hash:{digest}");
                if let Err(err) = cache.delete(&hash_key).await {
                    tracing::warn!(
                        key = hash_key,
                        error = %err,
                        "failed to delete api key cache entry by hash"
                    );
                }
            }
        }
    }
}

#[derive(Clone)]
struct ApiKeyCreateCarry {
    digest: String,
    hint: String,
    raw_key_for_response: Option<String>,
}

impl fmt::Debug for ApiKeyCreateCarry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiKeyCreateCarry")
            .field("digest", &self.digest)
            .field("hint", &self.hint)
            .field(
                "raw_key_for_response",
                &self.raw_key_for_response.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

#[derive(Debug, Clone)]
struct ApiKeyAffectedRows {
    rows: Vec<(String, Option<String>)>,
}

fn hash_api_key(raw: &str, encryption_secret: &str) -> String {
    legacy_hash_bare(&raw.trim().to_ascii_lowercase(), encryption_secret)
}

fn generate_raw_key() -> String {
    Uuid::new_v4().to_string()
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_valid_hint(value: &str) -> bool {
    value.len() == 4
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn hint_from_raw(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    if chars.len() >= 4 {
        chars[chars.len() - 4..].iter().collect()
    } else {
        lower
    }
}

/// Extracts `(value, is_explicitly_hashed)` from a JSON string or `{ "_type": "HashedString", "value": ..., "isHashed": ... }` object.
fn extract_api_key_input(value: &Value) -> Option<(String, bool)> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some((s.trim().to_string(), false)),
        Value::Object(map) => {
            let raw = map
                .get("value")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let is_hashed = map
                .get("isHashed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some((raw.to_string(), is_hashed))
        }
        _ => None,
    }
}

fn collect_row_ids_and_hashes(rows: &[PgRow]) -> Vec<(String, Option<String>)> {
    rows.iter()
        .filter_map(|row| {
            let id = row.get("_id").and_then(Value::as_str)?.to_string();
            let hash = row
                .get("apiKey")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            Some((id, hash))
        })
        .collect()
}

#[async_trait]
impl ModelHooks for ApiKeyHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let encryption_secret = ctx.service.encryption_secret();
        let supplied_key = create_by.data.get("apiKey").and_then(extract_api_key_input);
        let supplied_hint = create_by
            .data
            .get("apiKeyHint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let carry = if create_by.props.is_root {
            match supplied_key {
                Some((raw, is_explicitly_hashed))
                    if is_explicitly_hashed || (is_sha256_hex(&raw) && supplied_hint.is_some()) =>
                {
                    if !is_sha256_hex(&raw) {
                        return Err(DbError::BadData(
                            "An API key is stored as its SHA-256 hash. Make it with ApiKeyService.resetApiKey."
                                .to_string(),
                        ));
                    }
                    let Some(hint) = supplied_hint.filter(|h| is_valid_hint(h)) else {
                        return Err(DbError::BadData(
                            "An API key is written with its hint, its last four characters. Make it with ApiKeyService.resetApiKey."
                                .to_string(),
                        ));
                    };
                    ApiKeyCreateCarry {
                        digest: raw,
                        hint,
                        raw_key_for_response: None,
                    }
                }
                Some((raw, _)) => {
                    let digest = hash_api_key(&raw, encryption_secret);
                    let hint = hint_from_raw(&raw);
                    ApiKeyCreateCarry {
                        digest,
                        hint,
                        raw_key_for_response: Some(raw),
                    }
                }
                None => {
                    let raw = generate_raw_key();
                    let digest = hash_api_key(&raw, encryption_secret);
                    let hint = hint_from_raw(&raw);
                    ApiKeyCreateCarry {
                        digest,
                        hint,
                        raw_key_for_response: Some(raw),
                    }
                }
            }
        } else {
            // Non-root callers never choose their own key or hint; remove any stray keys
            // before post-hook column checks and stamp them in `on_create_permitted`.
            create_by.data.remove("apiKey");
            create_by.data.remove("apiKeyHint");
            let raw = generate_raw_key();
            let digest = hash_api_key(&raw, encryption_secret);
            let hint = hint_from_raw(&raw);
            ApiKeyCreateCarry {
                digest,
                hint,
                raw_key_for_response: Some(raw),
            }
        };

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(carry),
        ))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if let Some(carry) = on_create.carry_forward.get::<ApiKeyCreateCarry>() {
            on_create
                .create_by
                .data
                .insert("apiKey".to_string(), Value::String(carry.digest.clone()));
            on_create
                .create_by
                .data
                .insert("apiKeyHint".to_string(), Value::String(carry.hint.clone()));
        }
        Ok(())
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(carry) = on_create.carry_forward.get::<ApiKeyCreateCarry>() {
            if let Some(raw_key) = &carry.raw_key_for_response {
                created.insert("apiKey".to_string(), Value::String(raw_key.clone()));
            }
        }
        Ok(created)
    }

    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if !find_by.props.is_root {
            if let Some(select) = find_by.select.as_mut() {
                select.remove("apiKey");
            }
        }
        Ok(OnFind::new(find_by))
    }

    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        if !on_find.find_by.props.is_root {
            for row in &mut rows {
                row.remove("apiKey");
            }
        }
        Ok(rows)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_key = update_by.data.contains_key("apiKey");
        let touches_hint = update_by.data.contains_key("apiKeyHint");

        if !update_by.props.is_root && (touches_key || touches_hint) {
            return Err(DbError::NotAuthorized(
                API_KEY_WRITTEN_HERE_MESSAGE.to_string(),
            ));
        }

        if update_by.props.is_root && (touches_key || touches_hint) {
            let supplied_key = update_by.data.get("apiKey").and_then(extract_api_key_input);
            let supplied_hint = update_by
                .data
                .get("apiKeyHint")
                .and_then(Value::as_str)
                .map(str::trim);

            match supplied_key {
                Some((raw, is_explicitly_hashed)) => {
                    if !is_sha256_hex(&raw) {
                        if is_explicitly_hashed {
                            return Err(DbError::BadData(
                                "An API key is stored as its SHA-256 hash. Make it with ApiKeyService.resetApiKey."
                                    .to_string(),
                            ));
                        }
                        let digest = hash_api_key(&raw, ctx.service.encryption_secret());
                        let hint = hint_from_raw(&raw);
                        update_by
                            .data
                            .insert("apiKey".to_string(), Value::String(digest));
                        update_by
                            .data
                            .insert("apiKeyHint".to_string(), Value::String(hint));
                    } else {
                        if !supplied_hint.is_some_and(is_valid_hint) {
                            return Err(DbError::BadData(
                                "An API key is written with its hint, its last four characters. Make it with ApiKeyService.resetApiKey."
                                    .to_string(),
                            ));
                        }
                        update_by
                            .data
                            .insert("apiKey".to_string(), Value::String(raw));
                    }
                }
                None => {
                    return Err(DbError::BadData(
                        "An API key is stored as its SHA-256 hash. Make it with ApiKeyService.resetApiKey."
                            .to_string(),
                    ));
                }
            }
        }

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("apiKey".to_string(), Value::Bool(true)),
        ]);
        let affected = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(ApiKeyAffectedRows {
                rows: collect_row_ids_and_hashes(&affected),
            }),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let rows = on_update
            .carry_forward
            .get::<ApiKeyAffectedRows>()
            .map(|c| c.rows.as_slice())
            .unwrap_or(&[]);
        self.invalidate_keys(rows, updated_ids).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("apiKey".to_string(), Value::Bool(true)),
        ]);
        let affected = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(ApiKeyAffectedRows {
                rows: collect_row_ids_and_hashes(&affected),
            }),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let rows = on_delete
            .carry_forward
            .get::<ApiKeyAffectedRows>()
            .map(|c| c.rows.as_slice())
            .unwrap_or(&[]);
        self.invalidate_keys(rows, deleted_ids).await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use serde_json::json;

    #[tokio::test]
    async fn api_key_helpers_and_cache_invalidation_paths_work() {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let hooks = ApiKeyHooks::new(Some(cache));
        assert!(format!("{hooks:?}").contains("ApiKeyHooks"));
        let id = Uuid::new_v4();
        hooks
            .invalidate_keys(&[(id.to_string(), Some("a".repeat(64)))], &[id])
            .await;

        assert_eq!(hint_from_raw("ab"), "ab");
        assert_eq!(hint_from_raw("1234ABCD"), "abcd");
        assert!(is_valid_hint("0a9f"));
        assert!(!is_valid_hint("zzzz"));
        assert!(is_sha256_hex(&"a".repeat(64)));
        assert!(!is_sha256_hex("short"));
        assert_eq!(
            extract_api_key_input(&json!({ "value": "  abc  ", "isHashed": true })),
            Some(("abc".to_string(), true))
        );
        assert_eq!(extract_api_key_input(&json!(42)), None);
        let row = Map::from_iter([
            ("_id".to_string(), json!(id.to_string())),
            ("apiKey".to_string(), json!("hash-1")),
        ]);
        assert_eq!(
            collect_row_ids_and_hashes(&[row]),
            vec![(id.to_string(), Some("hash-1".to_string()))]
        );
    }

    #[test]
    fn api_key_create_carry_debug_redacts_raw_key() {
        let carry = ApiKeyCreateCarry {
            digest: "digest-hex".to_string(),
            hint: "abcd".to_string(),
            raw_key_for_response: Some("raw-secret-api-key-value".to_string()),
        };
        let debug = format!("{carry:?}");
        assert!(debug.contains("[REDACTED]"), "{debug}");
        assert!(
            !debug.contains("raw-secret-api-key-value"),
            "Debug must redact ApiKeyCreateCarry.raw_key_for_response: {debug}"
        );
    }
}
