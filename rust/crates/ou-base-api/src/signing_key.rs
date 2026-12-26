//! The key every token OneUptime signs is signed with (`TokenSigningKey.get()`), found as
//! Node finds it, so that both apps sign and check with the same one:
//!
//! - `ENCRYPTION_SECRET`, exactly as it is set, when the operator set one of their own;
//! - otherwise (unset, or a placeholder this repository ships) the installation's own key,
//!   kept in the `InstanceTokenSigningKey` row, made once by whichever app starts first
//!   (`InstanceTokenSigningKeyService.getOrCreateKey`).

use ou_crypto::is_encryption_secret_insecure;
use ou_db_pg::DbError;
use rand::RngCore;
use sqlx::PgPool;

/// The row the installation's key is kept in (`INSTANCE_TOKEN_SIGNING_KEY_ROW_ID`).
pub const INSTANCE_TOKEN_SIGNING_KEY_ROW_ID: &str = "00000000-0000-0000-0000-000000000000";

const BAD_INSTALLATION_KEY_MESSAGE: &str = "The InstanceTokenSigningKey table holds no well-formed token signing key, so OneUptime will not start signing with it. Delete its row and restart every OneUptime app and worker to generate a new one; everybody signs in again.";

/// `TokenSigningKey.get()` for an installation whose `ENCRYPTION_SECRET` is `encryption_secret`
/// (`None` when unset): the secret itself when it is the operator's own, or the installation's
/// key, made if no app has made it yet.
pub async fn token_signing_key(
    pool: &PgPool,
    encryption_secret: Option<&str>,
) -> Result<String, DbError> {
    match encryption_secret {
        Some(secret) if !is_encryption_secret_insecure(Some(secret)) => Ok(secret.to_string()),
        _ => installation_key(pool).await,
    }
}

/// The installation's key (`getOrCreateKey`): the row is written if there is none, with a new
/// key, and whatever the row then holds is the key, if it is 64 lower-case hex digits.
pub async fn installation_key(pool: &PgPool) -> Result<String, DbError> {
    sqlx::query(
        r#"INSERT INTO "InstanceTokenSigningKey" ("_id", "signingKey", "version",
            "createdByActorType")
        VALUES ($1::uuid, $2, 1, 'System')
        ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(INSTANCE_TOKEN_SIGNING_KEY_ROW_ID)
    .bind(generate_installation_key())
    .execute(pool)
    .await
    .map_err(database_error)?;
    let key: Option<String> = sqlx::query_scalar(
        r#"SELECT "signingKey" FROM "InstanceTokenSigningKey" WHERE "_id" = $1::uuid"#,
    )
    .bind(INSTANCE_TOKEN_SIGNING_KEY_ROW_ID)
    .fetch_optional(pool)
    .await
    .map_err(database_error)?;
    key.filter(|key| is_well_formed_installation_key(key))
        .ok_or_else(|| DbError::Database(BAD_INSTALLATION_KEY_MESSAGE.to_string()))
}

/// 32 random bytes as 64 lower-case hex digits (`TokenSigningKey.generateInstallationKey`).
pub fn generate_installation_key() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// `TokenSigningKey.isWellFormedInstallationKey`: 64 lower-case hex digits.
pub fn is_well_formed_installation_key(key: &str) -> bool {
    key.len() == 64
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A failure of the database itself: answered as a 500.
pub(crate) fn database_error(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}
