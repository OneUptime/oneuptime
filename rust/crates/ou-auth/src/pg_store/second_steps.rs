//! Gives an account a second step to sign in with: an authenticator app, or a key.

use super::*;
use sqlx::PgConnection;

/// Removes the backup codes of `user`'s account while it has no second step, for `write` to give it
/// one.
async fn end_codes_before_first_step(
    write: &mut PgConnection,
    user: Uuid,
) -> Result<(), AuthError> {
    sqlx::query(
        r#"DELETE FROM "UserTwoFactorBackupCode" WHERE "userId" = $1
           AND NOT EXISTS (SELECT 1 FROM "UserTotpAuth"
                           WHERE "userId" = $1 AND "isVerified" AND "deletedAt" IS NULL)
           AND NOT EXISTS (SELECT 1 FROM "UserWebAuthn"
                           WHERE "userId" = $1 AND "isVerified" AND "deletedAt" IS NULL)"#,
    )
    .bind(user)
    .execute(write)
    .await
    .map_err(failed)?;
    Ok(())
}

impl PgIdentityStore {
    pub(super) async fn pg_confirm_totp_authenticator(
        &self,
        user_id: &str,
        id: &str,
    ) -> Result<bool, AuthError> {
        let (Some(user), Some(id)) = (id_of(user_id), id_of(id)) else {
            return Ok(false);
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        end_codes_before_first_step(&mut write, user).await?;
        let confirmed = sqlx::query(
            r#"UPDATE "UserTotpAuth" SET "isVerified" = true, "twoFactorOtpUrl" = '',
                 "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(user)
        .execute(&mut *write)
        .await
        .map_err(failed)?;
        if confirmed.rows_affected() == 0 {
            return Ok(false);
        }
        write.commit().await.map_err(failed)?;
        Ok(true)
    }

    pub(super) async fn pg_save_webauthn_credential(
        &self,
        cred: StoredWebAuthnCredential,
    ) -> Result<(), AuthError> {
        let (Some(id), Some(user)) = (id_of(&cred.id), id_of(&cred.user_id)) else {
            return Err(AuthError::BadData(
                "A security key's IDs must be UUIDs.".to_string(),
            ));
        };
        // As `UserWebAuthnService` writes them: the key in standard base64,
        // the counter and the transports as text.
        let public_key = URL_SAFE_NO_PAD
            .decode(cred.public_key_cose_b64.as_bytes())
            .map_or(cred.public_key_cose_b64.clone(), |key| STANDARD.encode(key));
        let mut write = self.pool.begin().await.map_err(failed)?;
        end_codes_before_first_step(&mut write, user).await?;
        sqlx::query(
            r#"INSERT INTO "UserWebAuthn" ("_id", "userId", "name", "credentialId", "publicKey",
               "counter", "transports", "isVerified", "isPasskey", "version",
               "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, true, $8, 1, $9, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
               "counter" = EXCLUDED."counter", "transports" = EXCLUDED."transports",
               "isPasskey" = EXCLUDED."isPasskey", "version" = "UserWebAuthn"."version" + 1,
               "updatedAt" = now()"#,
        )
        .bind(id)
        .bind(user)
        .bind(&cred.name)
        .bind(&cred.credential_id)
        .bind(public_key)
        .bind(cred.counter.to_string())
        .bind(serde_json::to_string(&cred.transports).unwrap_or_default())
        .bind(cred.is_passkey)
        .bind(SYSTEM_ACTOR)
        .execute(&mut *write)
        .await
        .map_err(failed)?;
        write.commit().await.map_err(failed)
    }
}
