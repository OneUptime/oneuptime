//! The key the app signs its own tokens with, loaded as Node's App loads it
//! at boot (`InstanceTokenSigningKeyService.loadTokenSigningKey`), before it
//! mounts a route.
//!
//! It is `ENCRYPTION_SECRET` when the operator set one. An installation whose
//! `ENCRYPTION_SECRET` is unset or a placeholder the repository ships signs
//! with a key of its own instead, made by the first process to start and
//! kept in PostgreSQL (`InstanceTokenSigningKey`), so every Node and Rust
//! process, and every restart, signs and checks with the same one. The
//! cluster key the services call each other with is derived from it when
//! `ONEUPTIME_SECRET` is unset or shipped.

use std::sync::Arc;

use ou_auth::crypto_tokens::TokenSigningKey;
use ou_config::EnvSource;
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, ClusterKeyAuthorization, WrongClusterKeyLimit,
};
use sqlx::PgPool;

use crate::datastores::Datastores;

/// What Node's `EncryptionSecret` is when `ENCRYPTION_SECRET` is not set.
pub const DEFAULT_ENCRYPTION_SECRET: &str = "secret";

/// The row Node keeps the installation's signing key in
/// (`INSTANCE_TOKEN_SIGNING_KEY_ROW_ID`, the zero object id).
pub const TOKEN_SIGNING_KEY_ROW_ID: &str = "00000000-0000-0000-0000-000000000000";

/// Node's refusal of a stored key that is not 64 hexadecimal characters.
pub const MALFORMED_STORED_KEY: &str = "The InstanceTokenSigningKey table holds no well-formed token signing key, so OneUptime will not start signing with it. Delete its row and restart every OneUptime app and worker to generate a new one; everybody signs in again.";

/// Node's `EncryptionSecret`: `ENCRYPTION_SECRET`, or `"secret"`.
pub fn encryption_secret(env: &EnvSource) -> String {
    env.encryption_secret()
        .unwrap_or_else(|| DEFAULT_ENCRYPTION_SECRET.to_string())
}

/// The key this installation's services name to each other's internal routes
/// (`ClusterKeyAuthorization.getInstallationClusterKey`).
pub(crate) fn installation_cluster_key(env: &EnvSource, signing_key: &TokenSigningKey) -> String {
    let configured = env.get_non_empty("ONEUPTIME_SECRET");
    ou_security::installation_cluster_key(configured.as_deref(), signing_key.active_key())
}

/// The check of that key, behind which stands every route only OneUptime's own services call
/// (`ClusterKeyAuthorization::guard`). Wrong keys are counted for all servers together.
pub fn cluster_key_check(
    env: &EnvSource,
    datastores: &Datastores,
    signing_key: &TokenSigningKey,
) -> Arc<ClusterKeyAuthorization> {
    let wrong_keys = CacheRateLimitStore::new(datastores.app_cache());
    Arc::new(ClusterKeyAuthorization::new(
        env.get_non_empty("ONEUPTIME_SECRET"),
        signing_key.active_key(),
        Arc::new(WrongClusterKeyLimit::new(Arc::new(wrong_keys))),
        ClientIpResolver::from_env(env),
    ))
}

/// What the log says when the installation's own key signs (Node's
/// `InstanceTokenSigningKeyService`).
pub const INSTALLATION_TOKEN_SIGNING_KEY_LOADED_MESSAGE: &str = "ENCRYPTION_SECRET is unset or a placeholder shipped in the OneUptime repository, so sign-in and other tokens are signed with this installation's own random key, kept in the database.";

/// The key this installation signs with: `ENCRYPTION_SECRET` when it is the
/// operator's own, else the installation's key in PostgreSQL, made by the
/// first process to ask for it.
pub async fn token_signing_key(
    postgres: &PgPool,
    env: &EnvSource,
) -> Result<TokenSigningKey, String> {
    let mut key = TokenSigningKey::from_encryption_secret(Some(&encryption_secret(env)));
    if key.is_encryption_secret_used() {
        return Ok(key);
    }
    // Made by the first process to ask, kept by every other: the row this
    // statement inserts, or the one another process inserted first.
    let stored: Option<String> = sqlx::query_scalar(
        r#"WITH made AS (
               INSERT INTO "InstanceTokenSigningKey" ("_id", "signingKey", "version",
                   "createdByActorType")
               VALUES ($1::uuid, $2, 1, 'System')
               ON CONFLICT ("_id") DO NOTHING
               RETURNING "signingKey"
           )
           SELECT "signingKey" FROM made
           UNION ALL
           SELECT "signingKey" FROM "InstanceTokenSigningKey" WHERE "_id" = $1::uuid
           LIMIT 1"#,
    )
    .bind(TOKEN_SIGNING_KEY_ROW_ID)
    .bind(TokenSigningKey::generate_installation_key())
    .fetch_optional(postgres)
    .await
    .map_err(|error| format!("the installation's token signing key could not be read: {error}"))?;
    key.use_installation_key(stored.unwrap_or_default())
        .map_err(|_| MALFORMED_STORED_KEY.to_string())?;
    tracing::info!("{}", INSTALLATION_TOKEN_SIGNING_KEY_LOADED_MESSAGE);
    Ok(key)
}
