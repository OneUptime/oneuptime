//! What one action changes of an account ([`AccountChange`]), in the columns and rows it is about.
//! An email with a password link can be under way for a minute, and two people can change one
//! account at once: whatever else changed since the account was read stays.

use super::{at, failed, id_of, SYSTEM_ACTOR};
use crate::state::{AccountChange, BackupCodeSet};
use crate::DomainError;
use chrono::Utc;
use ou_db_pg::project_sso_consents::end_consents_of;
use sqlx::postgres::PgArguments;
use sqlx::PgConnection;
use uuid::Uuid;

/// Writes `change` of the account `id` in the transaction `write`: whether what it changes was
/// there. The sessions a new password ends are the caller's to end.
pub(super) async fn write(
    write: &mut PgConnection,
    id: Uuid,
    change: AccountChange<'_>,
) -> Result<bool, DomainError> {
    match change {
        AccountChange::Password { hash, salt, .. } => {
            let account = sqlx::query(
                r#"UPDATE "User" SET "password" = $2, "passwordSalt" = $3,
                     "isPasswordGenerated" = false, "resetPasswordToken" = NULL,
                     "resetPasswordExpires" = NULL, "magicLinkToken" = NULL,
                     "magicLinkExpires" = NULL, "newUnverifiedTemporaryEmail" = NULL,
                     "newUnverifiedTemporaryEmailExpires" = NULL,
                     "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            );
            wrote_a_row(write, account.bind(id).bind(hash).bind(salt)).await
        }
        AccountChange::PasswordLink {
            token_hash,
            expires_at_ms,
        } => write_password_link(write, id, Some((token_hash, expires_at_ms)), None).await,
        AccountChange::PasswordLinkTakenBack { token_hash, former } => {
            write_password_link(write, id, former, Some(token_hash)).await
        }
        AccountChange::TwoFactorAuth(is_asked) => {
            let account = sqlx::query(
                r#"UPDATE "User" SET "enableTwoFactorAuth" = $2,
                     "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            );
            let is_written = wrote_a_row(write, account.bind(id).bind(is_asked)).await?;
            // They confirm single sign-on again, with their second step.
            if is_asked {
                end_consents_of(write, &[id]).await.map_err(failed)?;
            }
            Ok(is_written)
        }
        AccountChange::SecondStepsRemoved => {
            let is_there = hold_account(write, id).await?;
            if is_there {
                remove_second_steps(write, id).await?;
            }
            Ok(is_there)
        }
        AccountChange::SavedSettingsCleared {
            is_master_admin_included,
        } => {
            let account = sqlx::query(
                r#"UPDATE "User" SET "password" = NULL, "passwordSalt" = NULL,
                     "isPasswordGenerated" = false, "resetPasswordToken" = NULL,
                     "resetPasswordExpires" = NULL, "magicLinkToken" = NULL,
                     "magicLinkExpires" = NULL, "newUnverifiedTemporaryEmail" = NULL,
                     "newUnverifiedTemporaryEmailExpires" = NULL, "enableTwoFactorAuth" = false,
                     "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL AND ($2 OR "isMasterAdmin" = false)"#,
            );
            let is_cleared =
                wrote_a_row(write, account.bind(id).bind(is_master_admin_included)).await?;
            if is_cleared {
                remove_second_steps(write, id).await?;
            }
            Ok(is_cleared)
        }
        AccountChange::AuthenticatorConfirmed {
            app_id,
            first_codes,
        } => {
            if !hold_account(write, id).await? {
                return Ok(false);
            }
            let app = sqlx::query(
                r#"UPDATE "UserTotpAuth" SET "isVerified" = true, "twoFactorOtpUrl" = '',
                     "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $2 AND "userId" = $1 AND "deletedAt" IS NULL"#,
            );
            let is_confirmed = wrote_a_row(write, app.bind(id).bind(id_of(app_id))).await?;
            if is_confirmed && !first_codes.hashes.is_empty() {
                remove_rows(write, id, "UserTwoFactorBackupCode").await?;
                add_backup_codes(write, id, first_codes).await?;
            }
            Ok(is_confirmed)
        }
        AccountChange::BackupCodes(codes) => {
            let is_there = hold_account(write, id).await?;
            if is_there {
                remove_rows(write, id, "UserTwoFactorBackupCode").await?;
                add_backup_codes(write, id, codes).await?;
            }
            Ok(is_there)
        }
    }
}

/// Whether `statement` wrote a row.
async fn wrote_a_row(
    write: &mut PgConnection,
    statement: sqlx::query::Query<'_, sqlx::Postgres, PgArguments>,
) -> Result<bool, DomainError> {
    let done = statement.execute(write).await.map_err(failed)?;
    Ok(done.rows_affected() > 0)
}

/// Writes `link` - its token's hash and its end, or none - as the password link of the account
/// `id`: only in place of the link `replaced`, if that says one.
async fn write_password_link(
    write: &mut PgConnection,
    id: Uuid,
    link: Option<(&str, i64)>,
    replaced: Option<&str>,
) -> Result<bool, DomainError> {
    let account = sqlx::query(
        r#"UPDATE "User" SET "resetPasswordToken" = $2, "resetPasswordExpires" = $3,
             "version" = "version" + 1, "updatedAt" = now()
           WHERE "_id" = $1 AND "deletedAt" IS NULL
             AND ($4::text IS NULL OR "resetPasswordToken" = $4)"#,
    )
    .bind(id)
    .bind(link.map(|(token_hash, _)| token_hash))
    .bind(link.and_then(|(_, expires_at_ms)| at(expires_at_ms)))
    .bind(replaced);
    wrote_a_row(write, account).await
}

/// Whether the account `id` is there, held until the transaction ends: of two changes of one
/// account's second steps, the later one finds what the first left.
async fn hold_account(write: &mut PgConnection, id: Uuid) -> Result<bool, DomainError> {
    let held: Option<i32> = sqlx::query_scalar(
        r#"SELECT 1 FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL FOR NO KEY UPDATE"#,
    )
    .bind(id)
    .fetch_optional(write)
    .await
    .map_err(failed)?;
    Ok(held.is_some())
}

async fn remove_second_steps(write: &mut PgConnection, user: Uuid) -> Result<(), DomainError> {
    for table in ["UserTotpAuth", "UserWebAuthn", "UserTwoFactorBackupCode"] {
        remove_rows(&mut *write, user, table).await?;
    }
    Ok(())
}

/// Removes every row of `table` that is `user`'s.
async fn remove_rows(write: &mut PgConnection, user: Uuid, table: &str) -> Result<(), DomainError> {
    let statement = format!(r#"DELETE FROM "{table}" WHERE "userId" = $1"#);
    sqlx::query(sqlx::AssertSqlSafe(statement))
        .bind(user)
        .execute(write)
        .await
        .map_err(failed)?;
    Ok(())
}

async fn add_backup_codes(
    write: &mut PgConnection,
    user: Uuid,
    codes: BackupCodeSet<'_>,
) -> Result<(), DomainError> {
    let ids: Vec<Uuid> = codes.hashes.iter().map(|_| Uuid::new_v4()).collect();
    sqlx::query(
        r#"INSERT INTO "UserTwoFactorBackupCode" ("_id", "userId", "codeHash", "version",
             "createdByActorType", "createdAt", "updatedAt")
           SELECT code."id", $1, code."hash", 1, $4, $5, $5
           FROM UNNEST($2::uuid[], $3::text[]) AS code("id", "hash")"#,
    )
    .bind(user)
    .bind(ids)
    .bind(codes.hashes)
    .bind(SYSTEM_ACTOR)
    .bind(at(codes.made_at_ms).unwrap_or_else(Utc::now))
    .execute(write)
    .await
    .map_err(failed)?;
    Ok(())
}
