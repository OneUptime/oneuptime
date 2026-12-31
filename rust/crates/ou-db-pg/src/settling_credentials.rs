//! Whether a server of the release before may still read a credential as it is stored.
//!
//! A column that a release starts to encrypt is written as it was until its data migration is a
//! day old: while an upgrade rolls out, and for a day in which it may be taken back, the release
//! before reads the column, and would take the ciphertext for the value. The job
//! `CredentialsAtRest:EncryptInPlace` encrypts what was written so.

use sqlx::{PgExecutor, Row};

/// The data migration that starts the day for users' authenticator secrets.
pub const TOTP_SECRETS_MIGRATION: &str = "Repair:UserTotpSecretsAreEncrypted";

/// Whether `migration` ran less than a day ago. One that no database records is not waited for.
pub async fn is_settling(
    executor: impl PgExecutor<'_>,
    migration: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query(
        r#"SELECT COALESCE(MIN("executedAt") > now() - interval '24 hours', false) AS "isSettling"
           FROM "DataMigrations"
           WHERE "name" = $1 AND "executed" = true AND "deletedAt" IS NULL"#,
    )
    .bind(migration)
    .fetch_one(executor)
    .await?
    .try_get("isSettling")
}
