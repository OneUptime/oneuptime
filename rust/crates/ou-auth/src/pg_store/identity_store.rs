//! `IdentityStore` implementation for [`PgIdentityStore`] (accounts, sessions, MFA, invitations, and delegators).

use super::*;
use crate::account_links::EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE;
use crate::account_mail::{JobOf, SpentBackupCode};
use crate::member_set_up::{accepted_invitations_on, verified_address_on};
use ou_db_pg::announce_update;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::settling_credentials::{is_settling, TOTP_SECRETS_MIGRATION};

/// How many backup codes the account `$1` has left.
const COUNT_UNUSED_BACKUP_CODES: &str = r#"SELECT count(*) FROM "UserTwoFactorBackupCode"
   WHERE "userId" = $1 AND "usedAt" IS NULL AND "deletedAt" IS NULL"#;

/// What accepting an invitation changes in the membership.
pub(super) const ACCEPTED_INVITATION_COLUMNS: [&str; 2] =
    ["hasAcceptedInvitation", "invitationAcceptedAt"];

// ============================================================================
// The store
// ============================================================================

impl PgIdentityStore {
    /// Writes a new password, ends the sessions of the old one and queues `told`: all of it, or
    /// nothing. `false` when the registration token `spends` was spent before.
    async fn write_password(
        &self,
        (read, changed): (&UserRecord, &UserRecord),
        spends: Option<&str>,
        told: Option<&JobWithRecord>,
    ) -> Result<bool, AuthError> {
        let Some(user) = id_of(&read.id) else {
            return Ok(false);
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        if let Some(token) = spends {
            if !delete_email_token(&mut *write, token).await? {
                return Ok(false);
            }
        }
        // When consuming a password-reset token, atomically claim it inside the same
        // transaction so concurrent submissions with the same link cannot both succeed.
        if let (Some(reset_hash), None) = (
            read.reset_password_token.as_deref(),
            &changed.reset_password_token,
        ) {
            let claimed = sqlx::query(
                r#"UPDATE "User"
                   SET "resetPasswordToken" = NULL, "resetPasswordExpires" = NULL
                   WHERE "_id" = $1
                     AND "resetPasswordToken" = $2
                     AND "resetPasswordExpires" > now()
                     AND "deletedAt" IS NULL"#,
            )
            .bind(user)
            .bind(reset_hash)
            .execute(&mut *write)
            .await
            .map_err(failed)?;
            if claimed.rows_affected() == 0 {
                return Ok(false);
            }
        }
        write_account(&mut write, read, changed).await?;
        // The link proved the address too. Where nobody had, whoever chose the last password may
        // have added more to sign in with. Two-factor authentication stays: a mailbox alone does
        // not get past it.
        if note_proved(&mut *write, user, false).await? {
            remove_other_ways_in(&mut write, user, None).await?;
        }
        let ended = end_sessions(&mut *write, r#""userId" = $1"#, &[user], PASSWORD_RESET).await?;
        if let Some(job) = told {
            job.queue_on(&mut write).await.map_err(failed)?;
        }
        write.commit().await.map_err(failed)?;
        self.end_sessions_everywhere(ended, None).await;
        Ok(true)
    }
}

#[async_trait]
impl IdentityStore for PgIdentityStore {
    async fn get_global_settings(&self) -> Result<GlobalAuthSettings, AuthError> {
        let row = sqlx::query(
            r#"SELECT "disableSignup", "requireSsoForLogin", "requireTwoFactorAuthForMasterAdmins",
               "disableMagicLinkLogin", "blockedEmailDomains" FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let read = |column: &str| -> Result<bool, AuthError> {
            match &row {
                Some(row) => flag(row, column).map_err(failed),
                None => Ok(false),
            }
        };
        Ok(GlobalAuthSettings {
            disable_signup: read("disableSignup")?,
            is_sso_required: read("requireSsoForLogin")?,
            require_two_factor_for_master_admins: read("requireTwoFactorAuthForMasterAdmins")?,
            simulate_config_outage: false,
            first_account_setup_token: self.first_account_setup_token.read().clone(),
            disable_magic_link_login: read("disableMagicLinkLogin")?,
            blocked_email_domains: match &row {
                Some(row) => row
                    .try_get::<Option<String>, _>("blockedEmailDomains")
                    .map_err(failed)?,
                None => None,
            },
        })
    }

    async fn instance_saml_signing_key(&self) -> Result<Option<SamlSigningKey>, AuthError> {
        if let Some(stored) = self.read_instance_saml_signing_key().await? {
            return Ok(Some(stored));
        }
        // Offered with "insert unless one is stored", then read: a server that asked at the
        // same moment comes away with the same key pair.
        let made = SamlSigningKey::generate(SAML_SIGNING_CERTIFICATE_COMMON_NAME)?;
        sqlx::query(
            r#"INSERT INTO "InstanceSamlSigningKey" ("_id", "privateKey", "certificate", "version",
                   "createdByActorType")
               VALUES ($1, $2, $3, 1, 'System')
               ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(Uuid::nil())
        .bind(ou_crypto::encrypt(
            &made.private_key_pem,
            &self.encryption_secret,
        ))
        .bind(&made.certificate_pem)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        match self.read_instance_saml_signing_key().await? {
            Some(stored) => Ok(Some(stored)),
            None => Err(unusable_saml_signing_key()),
        }
    }

    async fn can_send_email_publicly(&self) -> Result<bool, AuthError> {
        let stored = self.read_server_email_row().await?;
        let can_send = |unreadable: &str| {
            let config = self.server_email_config_of(stored.as_ref(), unreadable)?;
            let env = &self.environment;
            Ok::<_, AuthError>(eval_can_send_email_publicly(config.as_ref(), env))
        };
        let answer = can_send("")?;
        // Email that is set up but for a secret nobody can read is not email that was never
        // set up.
        if !answer && can_send("unreadable")? {
            tracing::error!(
                "The secret of the server's email settings cannot be decrypted, so nobody can sign \
                 up. Enter it again in the Admin Dashboard under Settings > Notifications > \
                 Emails, or set ENCRYPTION_SECRET_PREVIOUS to the ENCRYPTION_SECRET it was saved \
                 with."
            );
            let refusal = IDENTITY_STORE_UNAVAILABLE_MESSAGE.to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        Ok(answer)
    }

    async fn is_email_known_not_set_up(&self) -> Result<bool, AuthError> {
        let read = self.read_server_email_row().await;
        match read.and_then(|stored| self.server_email_config_of(stored.as_ref(), "")) {
            Ok(config) => Ok(eval_is_email_known_not_set_up(
                config.as_ref(),
                &self.environment,
            )),
            Err(error) => {
                tracing::warn!(%error, "Could not read whether server email is set up.");
                Ok(false)
            }
        }
    }

    async fn is_awaiting_first_account(&self) -> Result<bool, AuthError> {
        sqlx::query_scalar(IS_AWAITING_FIRST_ACCOUNT_SQL)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)
    }

    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRecord>, AuthError> {
        let email = email.trim().to_ascii_lowercase();
        self.find_user_where(r#""email" = $1"#, &email).await
    }

    async fn find_user_by_id(&self, user_id: &str) -> Result<Option<UserRecord>, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(None);
        };
        self.find_user_where(r#""_id" = $1::uuid"#, &id.to_string())
            .await
    }

    async fn find_user_by_reset_token(&self, token: &str) -> Result<Option<UserRecord>, AuthError> {
        self.find_user_where(r#""resetPasswordToken" = $1"#, token)
            .await
    }

    async fn find_user_by_magic_link_token(
        &self,
        token: &str,
    ) -> Result<Option<UserRecord>, AuthError> {
        self.find_user_where(r#""magicLinkToken" = $1"#, token)
            .await
    }

    async fn consume_magic_link_token(
        &self,
        user_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(false);
        };
        // `UserService.consumeMagicLinkToken`: one conditional update, so of
        // two sign-ins that found one live link only one spends it.
        let done = sqlx::query(
            r#"UPDATE "User" SET "magicLinkToken" = NULL, "magicLinkExpires" = NULL,
               "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "magicLinkToken" = $2 AND "magicLinkExpires" > $3
               AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(token_hash)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(done.rows_affected() == 1)
    }

    async fn upsert_user(&self, mut user: UserRecord) -> Result<UserRecord, AuthError> {
        user.email = user.email.trim().to_ascii_lowercase();
        let id = id_of(&user.id)
            .ok_or_else(|| AuthError::BadData("An account's ID must be a UUID.".to_string()))?;
        check_name(&user.name)?;
        let slug = Slug::get_slug(nonempty(&user.name).unwrap_or("user"), Some(100));
        let profile_picture = user.profile_pic_id.as_deref().and_then(id_of);
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "timezone", "profilePictureId",
               "password", "passwordSalt", "isPasswordGenerated", "isEmailVerified", "isBlocked",
               "isMasterAdmin", "enableTwoFactorAuth", "resetPasswordToken",
               "resetPasswordExpires", "magicLinkToken", "magicLinkExpires", "version",
               "createdByActorType", "clockFormat", "language", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
               $17, 1, $18, $19, $20, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "email" = EXCLUDED."email",
               "name" = EXCLUDED."name", "timezone" = EXCLUDED."timezone",
               "clockFormat" = EXCLUDED."clockFormat", "language" = EXCLUDED."language",
               "profilePictureId" = EXCLUDED."profilePictureId",
               "password" = EXCLUDED."password", "passwordSalt" = EXCLUDED."passwordSalt",
               "isPasswordGenerated" = EXCLUDED."isPasswordGenerated",
               "isEmailVerified" = EXCLUDED."isEmailVerified",
               "isBlocked" = EXCLUDED."isBlocked", "isMasterAdmin" = EXCLUDED."isMasterAdmin",
               "enableTwoFactorAuth" = EXCLUDED."enableTwoFactorAuth",
               "resetPasswordToken" = EXCLUDED."resetPasswordToken",
               "resetPasswordExpires" = EXCLUDED."resetPasswordExpires",
               "magicLinkToken" = EXCLUDED."magicLinkToken",
               "magicLinkExpires" = EXCLUDED."magicLinkExpires",
               "version" = "User"."version" + 1, "updatedAt" = now()"#,
        )
        .bind(id)
        .bind(&user.email)
        .bind(nonempty(&user.name))
        .bind(&slug)
        .bind(&user.timezone)
        .bind(profile_picture)
        .bind(nonempty(&user.password_hash))
        .bind(&user.password_salt)
        .bind(user.is_password_generated)
        .bind(user.is_email_verified)
        .bind(user.is_blocked)
        .bind(user.is_master_admin)
        .bind(user.enable_two_factor_auth)
        .bind(&user.reset_password_token)
        .bind(user.reset_password_expires_at)
        .bind(&user.magic_link_token)
        .bind(user.magic_link_expires_at)
        .bind(SYSTEM_ACTOR)
        .bind(&user.clock_format)
        .bind(&user.language)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(user)
    }

    async fn update_user(&self, read: &UserRecord, changed: &UserRecord) -> Result<(), AuthError> {
        let mut write = self.pool.begin().await.map_err(failed)?;
        write_account(&mut write, read, changed).await?;
        write.commit().await.map_err(failed)
    }

    async fn update_unproved_user(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
    ) -> Result<(), AuthError> {
        let mut write = self.pool.begin().await.map_err(failed)?;
        write_account(&mut write, read, changed).await?;
        sqlx::query(
            r#"UPDATE "User" SET "isEmailUnproved" = true
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(&read.id))
        .execute(&mut *write)
        .await
        .map_err(failed)?;
        write.commit().await.map_err(failed)
    }

    async fn set_password_and_end_sessions(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
        spends: Option<&str>,
    ) -> Result<bool, AuthError> {
        self.write_password((read, changed), spends, None).await
    }

    async fn set_password_and_tell(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
        told: Option<&JobWithRecord>,
    ) -> Result<bool, AuthError> {
        self.write_password((read, changed), None, told).await
    }

    async fn has_been_signed_in_to(&self, user_id: &str) -> Result<bool, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(false);
        };
        // An account's last use outlives its sessions, which are deleted some time after they end.
        sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "User" WHERE "_id" = $1 AND "lastActive" IS NOT NULL)
                   OR EXISTS (SELECT 1 FROM "UserSession" WHERE "userId" = $1)"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)
    }

    async fn is_address_unproved(&self, user_id: &str) -> Result<bool, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(false);
        };
        sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "User"
                   WHERE "_id" = $1 AND "isEmailUnproved" AND "deletedAt" IS NULL)"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)
    }

    async fn note_address_proved(&self, user_id: &str) -> Result<(), AuthError> {
        match id_of(user_id) {
            Some(user) => note_proved(&self.pool, user, true).await.map(drop),
            None => Ok(()),
        }
    }

    async fn give_to_owner_of_address(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
        own_app: Option<&str>,
    ) -> Result<bool, AuthError> {
        let Some(user) = id_of(&read.id) else {
            return Ok(false);
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        if !note_proved(&mut *write, user, true).await? {
            return Ok(false);
        }
        write_account(&mut write, read, changed).await?;
        remove_other_ways_in(&mut write, user, own_app.and_then(id_of)).await?;
        let ended = end_sessions(&mut *write, r#""userId" = $1"#, &[user], ADDRESS_PROVED).await?;
        write.commit().await.map_err(failed)?;
        self.end_sessions_everywhere(ended, None).await;
        Ok(true)
    }

    async fn end_sign_ins_without_sso(&self, user_id: &str) -> Result<(), AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(());
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        sqlx::query(
            r#"DELETE FROM "McpOAuthGrant"
               WHERE "userId" = $1 AND ("ssoProviderType" IS NULL OR "ssoExpiresAt" IS NULL)"#,
        )
        .bind(user)
        .execute(&mut *write)
        .await
        .map_err(failed)?;
        let without_sso = r#""userId" = $1
             AND ("additionalInfo" ->> 'isGlobalLogin') IS DISTINCT FROM 'false'"#;
        let ended = end_sessions(&mut *write, without_sso, &[user], ADDRESS_PROVED).await?;
        write.commit().await.map_err(failed)?;
        self.end_sessions_everywhere(ended, None).await;
        Ok(())
    }

    async fn signed_in_from(&self, user_id: &str) -> Result<Vec<SignedInFrom>, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(Vec::new());
        };
        let kept: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT DISTINCT "userAgent", "additionalInfo" ->> 'signInLocation'
               FROM "UserSession" WHERE "userId" = $1"#,
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let from = kept.into_iter().map(|(user_agent, location)| SignedInFrom {
            user_agent,
            location,
        });
        Ok(from.collect())
    }

    async fn create_first_user(
        &self,
        user: UserRecord,
        attribution: Option<&SignUpAttribution>,
    ) -> Result<Option<UserRecord>, AuthError> {
        let mut election = self.pool.begin().await.map_err(failed)?;
        sqlx::query(FIRST_ACCOUNT_LOCK_SQL)
            .execute(&mut *election)
            .await
            .map_err(failed)?;
        let is_awaiting: bool = sqlx::query_scalar(IS_AWAITING_FIRST_ACCOUNT_SQL)
            .fetch_one(&mut *election)
            .await
            .map_err(failed)?;
        if !is_awaiting {
            return Ok(None);
        }
        let user = insert_account(&mut *election, user, attribution).await?;
        election.commit().await.map_err(failed)?;
        self.notify_account_created(&user, attribution);
        Ok(Some(user))
    }

    async fn create_user_with_attribution(
        &self,
        user: UserRecord,
        attribution: Option<&SignUpAttribution>,
    ) -> Result<UserRecord, AuthError> {
        let user = insert_account(&self.pool, user, attribution).await?;
        self.notify_account_created(&user, attribution);
        Ok(user)
    }

    async fn update_user_signup_profile(
        &self,
        user_id: &str,
        profile: &SignUpProfile,
    ) -> Result<(), AuthError> {
        if !profile.has_values() {
            return Ok(());
        }
        let Some(id) = id_of(user_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "User"
               SET "companyName" = COALESCE($2, "companyName"),
                   "companyPhoneNumber" = COALESCE($3, "companyPhoneNumber"),
                   "jobRole" = COALESCE($4, "jobRole"),
                   "companySize" = COALESCE($5, "companySize"),
                   "referral" = COALESCE($6, "referral"),
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(&profile.company_name)
        .bind(&profile.company_phone_number)
        .bind(&profile.job_role)
        .bind(&profile.company_size)
        .bind(&profile.referral)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn find_user_pending_email_change(
        &self,
        user_id: &str,
    ) -> Result<Option<String>, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(None);
        };
        let email: Option<String> = sqlx::query_scalar(
            r#"SELECT "newUnverifiedTemporaryEmail"
               FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?
        .flatten();
        Ok(email
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty()))
    }

    async fn set_user_pending_email_change(
        &self,
        user_id: &str,
        pending_email: Option<&str>,
    ) -> Result<(), AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(());
        };
        let normalized = pending_email
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        sqlx::query(
            r#"UPDATE "User"
               SET "newUnverifiedTemporaryEmail" = $2, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(normalized)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn confirm_user_email_change(
        &self,
        user_id: &str,
        new_email: &str,
    ) -> Result<Option<ConfirmedEmailChange>, AuthError> {
        self.confirm_user_email_change_and_tell(user_id, new_email, &|_| None)
            .await
    }

    async fn confirm_user_email_change_and_tell(
        &self,
        user_id: &str,
        new_email: &str,
        told: &JobOf<'_, ConfirmedEmailChange>,
    ) -> Result<Option<ConfirmedEmailChange>, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(None);
        };
        let normalized = new_email.trim().to_ascii_lowercase();
        let row: Option<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT "email", "newUnverifiedTemporaryEmail"
               FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some((previous_email, Some(pending))) = row else {
            return Ok(None);
        };
        if !pending.trim().eq_ignore_ascii_case(&normalized) {
            return Ok(None);
        }
        let Some(mut user) = self.find_user_by_id(user_id).await? else {
            return Ok(None);
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        // A reset or sign-in link ends with the address it was sent to, in the same statement:
        // whoever reads the old mailbox could otherwise take the account after it has moved. And
        // the account moves only while it still waits for this address: a new password ends that.
        let written = sqlx::query(
            r#"UPDATE "User"
               SET "resetPasswordToken" =
                       CASE WHEN lower("email") = $2 THEN "resetPasswordToken" END,
                   "resetPasswordExpires" =
                       CASE WHEN lower("email") = $2 THEN "resetPasswordExpires" END,
                   "magicLinkToken" = CASE WHEN lower("email") = $2 THEN "magicLinkToken" END,
                   "magicLinkExpires" = CASE WHEN lower("email") = $2 THEN "magicLinkExpires" END,
                   "email" = $2,
                   "newUnverifiedTemporaryEmail" = NULL,
                   "newUnverifiedTemporaryEmailExpires" = NULL,
                   "isEmailVerified" = true,
                   "isEmailUnproved" = NULL,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL
                 AND lower(trim("newUnverifiedTemporaryEmail")) = $2"#,
        )
        .bind(id)
        .bind(&normalized)
        .execute(&mut *write)
        .await;
        match written {
            Ok(done) if done.rows_affected() == 0 => return Ok(None),
            Ok(_) => {}
            Err(error) => {
                // Another account took the address since the caller looked for its owner.
                let refusal = error.as_database_error();
                let is_taken = refusal.is_some_and(|refusal| refusal.is_unique_violation());
                return Err(match is_taken {
                    true => AuthError::BadData(EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE.to_string()),
                    false => failed(error),
                });
            }
        }
        verified_address_on(&mut write, id).await.map_err(failed)?;
        let mut ended_sessions: Vec<Uuid> = Vec::new();
        if !previous_email.eq_ignore_ascii_case(&normalized) {
            user.reset_password_token = None;
            user.reset_password_expires_at = None;
            user.magic_link_token = None;
            user.magic_link_expires_at = None;
            ended_sessions = sqlx::query_scalar(
                r#"UPDATE "UserSession"
                   SET "isRevoked" = true,
                       "revokedAt" = now(),
                       "revokedReason" = 'Email changed',
                       "updatedAt" = now()
                   WHERE "userId" = $1
                     AND "isRevoked" = false
                     AND "deletedAt" IS NULL
                   RETURNING "_id""#,
            )
            .bind(id)
            .fetch_all(&mut *write)
            .await
            .map_err(failed)?;
        }
        user.email = normalized;
        user.is_email_verified = true;
        let change = ConfirmedEmailChange {
            previous_email,
            user,
        };
        if let Some(job) = told(&change) {
            job.queue_on(&mut write).await.map_err(failed)?;
        }
        write.commit().await.map_err(failed)?;
        if !ended_sessions.is_empty() {
            self.end_sessions_everywhere(ended_sessions, None).await;
        }
        Ok(Some(change))
    }

    async fn upgrade_password_hash(
        &self,
        user_id: &str,
        stored_hash: &str,
        stored_salt: Option<&str>,
        hash: &str,
        salt: &str,
    ) -> Result<(), AuthError> {
        // The statement `updateColumnsByIdWithoutHooks` builds for it.
        sqlx::query(
            r#"UPDATE "User" SET "password" = $1, "passwordSalt" = $2,
               "isPasswordGenerated" = false
               WHERE "_id" = $3::uuid AND "password" IS NOT DISTINCT FROM $4
               AND "passwordSalt" IS NOT DISTINCT FROM $5"#,
        )
        .bind(hash)
        .bind(salt)
        .bind(user_id)
        .bind(stored_hash)
        .bind(stored_salt)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn create_session(
        &self,
        user_id: &str,
        is_global_login: bool,
        user_agent: Option<String>,
        ip_address: Option<String>,
    ) -> Result<UserSessionRecord, AuthError> {
        self.create_session_with_options(CreateSessionInput {
            user_id: user_id.to_string(),
            is_global_login,
            user_agent,
            ip_address,
            device: RequestDeviceInfo::default(),
            sign_in: None,
            origin: None,
        })
        .await
    }

    async fn create_session_with_options(
        &self,
        input: CreateSessionInput,
    ) -> Result<UserSessionRecord, AuthError> {
        let user = id_of(&input.user_id)
            .ok_or_else(|| AuthError::BadData("An account's ID must be a UUID.".to_string()))?;
        // `UserSessionService.generateRefreshToken` (`ObjectID.generate`).
        let refresh_token = Uuid::new_v4().to_string();
        let expires_at = Utc::now() + ChronoDuration::days(SESSION_IDLE_DAYS);
        let additional_info = build_session_additional_info(
            input.is_global_login,
            input.sign_in.as_ref(),
            input.origin.as_ref(),
        );
        let sql = format!(
            r#"INSERT INTO "UserSession" ("_id", "userId", "refreshToken",
               "refreshTokenExpiresAt", "lastActiveAt", "userAgent", "ipAddress",
               "deviceName", "deviceType", "deviceOS", "deviceBrowser", "isRevoked",
               "additionalInfo", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, now(), $5, $6, $7, $8, $9, $10, false, $11, 1, $12, now(), now())
               RETURNING {SESSION_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(Uuid::new_v4())
            .bind(user)
            .bind(self.hash(&refresh_token))
            .bind(expires_at)
            .bind(input.user_agent)
            .bind(truncate_short_text(
                input.ip_address.as_deref(),
                SHORT_TEXT_LIMIT,
            ))
            .bind(truncate_short_text(
                input.device.device_name.as_deref(),
                SHORT_TEXT_LIMIT,
            ))
            .bind(truncate_short_text(
                input.device.device_type.as_deref(),
                SHORT_TEXT_LIMIT,
            ))
            .bind(truncate_short_text(
                input.device.device_os.as_deref(),
                SHORT_TEXT_LIMIT,
            ))
            .bind(truncate_short_text(
                input.device.device_browser.as_deref(),
                SHORT_TEXT_LIMIT,
            ))
            .bind(additional_info)
            .bind(SYSTEM_ACTOR)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)?;
        let session = self.session_of(&row, refresh_token).map_err(failed)?;
        if let Some(id) = id_of(&session.id) {
            self.record_sign_in(SessionKind::User, id).await;
        }
        Ok(session)
    }

    async fn find_session_by_id(
        &self,
        session_id: &str,
    ) -> Result<Option<UserSessionRecord>, AuthError> {
        let Some(id) = id_of(session_id) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT {SESSION_COLUMNS} FROM "UserSession" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.map(|row| self.session_of(&row, String::new()))
            .transpose()
            .map_err(failed)
    }

    async fn find_live_session_by_refresh_token(
        &self,
        refresh_token: &str,
    ) -> Result<Option<UserSessionRecord>, AuthError> {
        let sql = format!(
            r#"SELECT {SESSION_COLUMNS} FROM "UserSession" WHERE ("refreshToken" = $1
               OR ("refreshToken" = $2 AND "updatedAt" > now() - make_interval(hours => $3)))
               AND "isRevoked" = false AND "deletedAt" IS NULL LIMIT 1"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.hash(refresh_token))
            .bind(self.hash(&self.successor(refresh_token)))
            .bind(REPLACED_REFRESH_TOKEN_HOURS)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.map(|row| self.session_of(&row, refresh_token.to_string()))
            .transpose()
            .map_err(failed)
    }

    async fn renew_session(
        &self,
        session_id: &str,
        refresh_token: &str,
        renewal: &SessionRenewal,
    ) -> Result<Option<UserSessionRecord>, AuthError> {
        // `renewSessionWithNewRefreshToken`: rotate the current token (`$12`) to its successor
        // (`$1`) and advance expiry/`updatedAt`. A grace-window retry of the superseded token
        // (where the DB already holds `$1`) returns the successor without resetting `updatedAt`
        // or extending `refreshTokenExpiresAt`, preventing unbounded sliding-window replay.
        let renewed = self.successor(refresh_token);
        let sql = format!(
            r#"UPDATE "UserSession" SET "refreshToken" = $1,
               "refreshTokenExpiresAt" = CASE WHEN "refreshToken" = $12 THEN $2 ELSE "refreshTokenExpiresAt" END,
               "lastActiveAt" = CASE WHEN "refreshToken" = $12 THEN $3 ELSE "lastActiveAt" END,
               "userAgent" = CASE WHEN "refreshToken" = $12 THEN COALESCE($4, "userAgent") ELSE "userAgent" END,
               "ipAddress" = CASE WHEN "refreshToken" = $12 THEN COALESCE($5, "ipAddress") ELSE "ipAddress" END,
               "deviceName" = CASE WHEN "refreshToken" = $12 THEN COALESCE($6, "deviceName") ELSE "deviceName" END,
               "deviceType" = CASE WHEN "refreshToken" = $12 THEN COALESCE($7, "deviceType") ELSE "deviceType" END,
               "deviceOS" = CASE WHEN "refreshToken" = $12 THEN COALESCE($8, "deviceOS") ELSE "deviceOS" END,
               "deviceBrowser" = CASE WHEN "refreshToken" = $12 THEN COALESCE($9, "deviceBrowser") ELSE "deviceBrowser" END,
               "additionalInfo" = CASE WHEN "refreshToken" = $12 THEN
                   COALESCE("additionalInfo", '{{}}'::jsonb)
                   || jsonb_build_object('reportsActivityWhileInUse', $10::boolean)
                   ELSE "additionalInfo" END,
               "updatedAt" = CASE WHEN "refreshToken" = $12 THEN now() ELSE "updatedAt" END,
               "version" = CASE WHEN "refreshToken" = $12 THEN "version" + 1 ELSE "version" END
               WHERE "_id" = $11::uuid
               AND ("refreshToken" = $12
                    OR ("refreshToken" = $1 AND "updatedAt" > now() - make_interval(hours => $13)))
               AND "isRevoked" = false AND "deletedAt" IS NULL
               RETURNING {SESSION_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.hash(&renewed))
            .bind(Utc::now() + ChronoDuration::days(SESSION_IDLE_DAYS))
            .bind(renewal.last_active_at)
            .bind(&renewal.user_agent)
            .bind(truncate_short_text(
                renewal.ip_address.as_deref(),
                SHORT_TEXT_LIMIT,
            ))
            .bind(truncate_short_text(
                renewal.device_name.as_deref(),
                SHORT_TEXT_LIMIT,
            ))
            .bind(truncate_short_text(
                renewal.device_type.as_deref(),
                SHORT_TEXT_LIMIT,
            ))
            .bind(truncate_short_text(
                renewal.device_os.as_deref(),
                SHORT_TEXT_LIMIT,
            ))
            .bind(truncate_short_text(
                renewal.device_browser.as_deref(),
                SHORT_TEXT_LIMIT,
            ))
            .bind(renewal.reports_activity_while_in_use)
            .bind(session_id)
            .bind(self.hash(refresh_token))
            .bind(REPLACED_REFRESH_TOKEN_HOURS)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.map(|row| self.session_of(&row, renewed))
            .transpose()
            .map_err(failed)
    }

    async fn end_session(
        &self,
        session_id: &str,
        reason: &str,
        last_active_at: Option<DateTime<Utc>>,
    ) -> Result<(), AuthError> {
        // Node's `revokeSessionById` reads no `isRevoked`: a session that had ended already is
        // written and announced again, and its end goes into the audit log once - Node records
        // the ends of the sessions it read as live before the write (`recordSessionEnds`).
        let ended: Vec<(Uuid, bool)> = sqlx::query_as(
            r#"UPDATE "UserSession" AS "session" SET "isRevoked" = true, "revokedAt" = now(),
               "revokedReason" = $2,
               "lastActiveAt" = COALESCE($3, "session"."lastActiveAt"),
               "updatedAt" = now(), "version" = "session"."version" + 1
               FROM (SELECT "_id", "isRevoked" FROM "UserSession"
                     WHERE "_id" = $1::uuid AND "deletedAt" IS NULL FOR UPDATE) AS "before"
               WHERE "session"."_id" = "before"."_id"
               RETURNING "session"."_id", "before"."isRevoked""#,
        )
        .bind(session_id)
        .bind(reason)
        .bind(last_active_at)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let written: Vec<Uuid> = ended.iter().map(|(id, _)| *id).collect();
        self.announce_ended(&written).await;
        let newly: Vec<Uuid> = ended
            .iter()
            .filter(|(_, had_ended)| !had_ended)
            .map(|(id, _)| *id)
            .collect();
        self.record_ended(&newly, None).await;
        Ok(())
    }

    async fn session_end_reason(&self, refresh_token: &str) -> Result<Option<String>, AuthError> {
        let reason: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "revokedReason" FROM "UserSession" WHERE "refreshToken" IN ($1, $2)
               AND "isRevoked" = true AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(self.hash(refresh_token))
        .bind(self.hash(&self.successor(refresh_token)))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(reason.flatten())
    }

    async fn list_user_sessions(&self, user_id: &str) -> Result<Vec<UserSessionRecord>, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            r#"SELECT {SESSION_COLUMNS} FROM "UserSession" WHERE "userId" = $1
               AND "isRevoked" = false AND "refreshTokenExpiresAt" > now()
               AND "deletedAt" IS NULL ORDER BY "createdAt""#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        rows.iter()
            .map(|row| self.session_of(row, String::new()))
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn revoke_session(
        &self,
        session_id: &str,
        user_id: Option<&str>,
        signed_out_from: Option<&str>,
    ) -> Result<bool, AuthError> {
        let Some(id) = id_of(session_id) else {
            return Ok(false);
        };
        let revoked = match user_id {
            Some(user_id) => match id_of(user_id) {
                Some(user) => {
                    let condition = r#""_id" = $1 AND "userId" = $2"#;
                    self.sign_out_of(condition, &[id, user], signed_out_from)
                        .await?
                }
                None => 0,
            },
            None => {
                self.sign_out_of(r#""_id" = $1"#, &[id], signed_out_from)
                    .await?
            }
        };
        Ok(revoked > 0)
    }

    async fn revoke_other_sessions(
        &self,
        user_id: &str,
        except_session_id: &str,
        signed_out_from: Option<&str>,
    ) -> Result<usize, AuthError> {
        let (Some(user), Some(except)) = (id_of(user_id), id_of(except_session_id)) else {
            return Ok(0);
        };
        let condition = r#""userId" = $1 AND "_id" <> $2"#;
        self.sign_out_of(condition, &[user, except], signed_out_from)
            .await
    }

    async fn record_session_saml_sign_in(
        &self,
        session_id: &str,
        sign_in: SamlSessionSignIn,
    ) -> Result<(), AuthError> {
        let Some(id) = id_of(session_id) else {
            return Ok(());
        };
        let mut record = json!({
            "providerType": sign_in.provider_type,
            "providerId": sign_in.provider_id,
            "nameId": ou_crypto::encrypt(&sign_in.name_id.value, &self.encryption_secret),
        });
        for (field, value) in [
            ("nameIdFormat", sign_in.name_id.format),
            ("nameIdNameQualifier", sign_in.name_id.name_qualifier),
            ("nameIdSpNameQualifier", sign_in.name_id.sp_name_qualifier),
        ] {
            if let Some(value) = value {
                record[field] = json!(value);
            }
        }
        if let Some(index) = sign_in.session_index {
            record["sessionIndex"] = json!(ou_crypto::encrypt(&index, &self.encryption_secret));
        }
        sqlx::query(
            r#"UPDATE "UserSession" SET "identityProviderSignOut" = $1, "updatedAt" = now(),
               "version" = "version" + 1 WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(record)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn record_session_oidc_sign_in(
        &self,
        session_id: &str,
        sign_in: OidcSessionSignIn,
    ) -> Result<(), AuthError> {
        let Some(id) = id_of(session_id) else {
            return Ok(());
        };
        let record = json!({
            "providerType": sign_in.provider_type,
            "providerId": sign_in.provider_id,
            "endSessionEndpoint": sign_in.end_session_endpoint,
            "idToken": ou_crypto::encrypt(&sign_in.id_token, &self.encryption_secret),
        });
        sqlx::query(
            r#"UPDATE "UserSession" SET "identityProviderSignOut" = $1, "updatedAt" = now(),
               "version" = "version" + 1 WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(record)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn forget_identity_provider_sign_out(&self, session_id: &str) -> Result<(), AuthError> {
        let Some(id) = id_of(session_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "UserSession" SET "identityProviderSignOut" = NULL, "updatedAt" = now(),
               "version" = "version" + 1
               WHERE "_id" = $1 AND "identityProviderSignOut" IS NOT NULL"#,
        )
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn list_webauthn_credentials(
        &self,
        user_id: &str,
    ) -> Result<Vec<StoredWebAuthnCredential>, AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            r#"SELECT {WEBAUTHN_COLUMNS} FROM "UserWebAuthn" WHERE "userId" = $1
               AND "isVerified" = true AND "deletedAt" IS NULL ORDER BY "createdAt" DESC"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(user)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        rows.iter()
            .map(webauthn_of)
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn find_webauthn_credential_by_cred_id(
        &self,
        credential_id: &str,
    ) -> Result<Option<StoredWebAuthnCredential>, AuthError> {
        let sql = format!(
            r#"SELECT {WEBAUTHN_COLUMNS} FROM "UserWebAuthn" WHERE "credentialId" = $1
               AND "isVerified" = true AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(credential_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.as_ref().map(webauthn_of).transpose().map_err(failed)
    }

    async fn save_webauthn_credential(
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
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn set_webauthn_counter(&self, id: &str, counter: u32) -> Result<bool, AuthError> {
        let Some(id) = id_of(id) else {
            return Ok(false);
        };
        let done = sqlx::query(
            r#"UPDATE "UserWebAuthn" SET "counter" = $2, "version" = "version" + 1,
               "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL
                 AND (
                   ($3 = 0 AND (CASE WHEN "counter" ~ '^[0-9]+$' THEN "counter"::bigint ELSE 0 END) = 0)
                   OR (CASE WHEN "counter" ~ '^[0-9]+$' THEN "counter"::bigint ELSE 0 END) < $3
                 )"#,
        )
        .bind(id)
        .bind(counter.to_string())
        .bind(i64::from(counter))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    async fn list_totp_authenticators(
        &self,
        user_id: &str,
    ) -> Result<Vec<TotpAuthenticatorRecord>, AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            r#"SELECT {TOTP_COLUMNS} FROM "UserTotpAuth" WHERE "userId" = $1
               AND "deletedAt" IS NULL ORDER BY "createdAt" DESC"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(user)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        rows.iter()
            .map(|row| {
                let mut rec = totp_of(row)?;
                rec.secret = self.decrypt(rec.secret);
                rec.otp_url = self.decrypt(rec.otp_url);
                Ok(rec)
            })
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn save_totp_authenticator(
        &self,
        authenticator: TotpAuthenticatorRecord,
    ) -> Result<(), AuthError> {
        let (Some(id), Some(user)) = (id_of(&authenticator.id), id_of(&authenticator.user_id))
        else {
            return Err(AuthError::BadData(
                "An authenticator's IDs must be UUIDs.".to_string(),
            ));
        };
        let is_settling = is_settling(&self.pool, TOTP_SECRETS_MIGRATION)
            .await
            .map_err(failed)?;
        let stored = |value: &str| {
            if is_settling {
                value.to_owned()
            } else {
                self.encrypt(value)
            }
        };
        let stored_secret = stored(&authenticator.secret);
        let stored_otp_url = if authenticator.is_verified || authenticator.otp_url.is_empty() {
            String::new()
        } else {
            stored(&authenticator.otp_url)
        };
        sqlx::query(
            r#"INSERT INTO "UserTotpAuth" ("_id", "userId", "name", "twoFactorSecret",
               "twoFactorOtpUrl", "isVerified", "version", "createdByActorType", "createdAt",
               "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, $7, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
               "isVerified" = EXCLUDED."isVerified",
               "twoFactorOtpUrl" = CASE WHEN EXCLUDED."isVerified" THEN '' ELSE "UserTotpAuth"."twoFactorOtpUrl" END,
               "version" = "UserTotpAuth"."version" + 1, "updatedAt" = now()"#,
        )
        .bind(id)
        .bind(user)
        .bind(&authenticator.name)
        .bind(&stored_secret)
        .bind(&stored_otp_url)
        .bind(authenticator.is_verified)
        .bind(SYSTEM_ACTOR)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn confirm_totp_authenticator(&self, user_id: &str, id: &str) -> Result<bool, AuthError> {
        let confirmed = sqlx::query(
            r#"UPDATE "UserTotpAuth" SET "isVerified" = true, "twoFactorOtpUrl" = '',
                 "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(id))
        .bind(id_of(user_id))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(confirmed.rows_affected() == 1)
    }

    async fn delete_unverified_totp_authenticators(&self, user_id: &str) -> Result<(), AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(());
        };
        sqlx::query(r#"DELETE FROM "UserTotpAuth" WHERE "userId" = $1 AND "isVerified" = false"#)
            .bind(user)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn count_unused_backup_codes(&self, user_id: &str) -> Result<usize, AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(0);
        };
        let count: i64 = sqlx::query_scalar(COUNT_UNUSED_BACKUP_CODES)
            .bind(user)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    async fn add_backup_codes(
        &self,
        user_id: &str,
        code_hashes: &[String],
    ) -> Result<(), AuthError> {
        let user = id_of(user_id)
            .ok_or_else(|| AuthError::BadData("An account's ID must be a UUID.".to_string()))?;
        for hash in code_hashes {
            sqlx::query(
                r#"INSERT INTO "UserTwoFactorBackupCode" ("_id", "userId", "codeHash", "version",
                   "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, 1, $4, now(), now())"#,
            )
            .bind(Uuid::new_v4())
            .bind(user)
            .bind(hash)
            .bind(SYSTEM_ACTOR)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        }
        Ok(())
    }

    async fn consume_backup_code(&self, user_id: &str, code_hash: &str) -> Result<bool, AuthError> {
        let spent = self
            .spend_backup_code(user_id, code_hash, &|_| None)
            .await?;
        Ok(spent.is_some())
    }

    async fn spend_backup_code(
        &self,
        user_id: &str,
        code_hash: &str,
        told: &JobOf<'_, usize>,
    ) -> Result<Option<SpentBackupCode>, AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(None);
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        // `UserTwoFactorBackupCodeService.consumeCode`'s statement.
        let done = sqlx::query(
            r#"UPDATE "UserTwoFactorBackupCode" SET "usedAt" = $1,
               "updatedAt" = CURRENT_TIMESTAMP WHERE "userId" = $2 AND "codeHash" = $3
               AND "usedAt" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(Utc::now())
        .bind(user)
        .bind(code_hash)
        .execute(&mut *write)
        .await
        .map_err(failed)?;
        if done.rows_affected() == 0 {
            return Ok(None);
        }
        let left: i64 = sqlx::query_scalar(COUNT_UNUSED_BACKUP_CODES)
            .bind(user)
            .fetch_one(&mut *write)
            .await
            .map_err(failed)?;
        let left = usize::try_from(left).unwrap_or(0);
        if let Some(job) = told(&left) {
            job.queue_on(&mut write).await.map_err(failed)?;
        }
        write.commit().await.map_err(failed)?;
        Ok(Some(SpentBackupCode { left: Some(left) }))
    }

    async fn find_invitation(&self, token: &str) -> Result<Option<InvitationRecord>, AuthError> {
        let Some(id) = id_of(token) else {
            return Ok(None);
        };
        let sql = format!(r#"{INVITATION_QUERY} AND m."_id" = $1"#);
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.as_ref().map(invitation_of).transpose().map_err(failed)
    }

    async fn accept_invitation(&self, token: &str, user_id: &str) -> Result<(), AuthError> {
        let (Some(id), Some(user)) = (id_of(token), id_of(user_id)) else {
            return Ok(());
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        let accepted: Option<(Uuid, bool)> = sqlx::query_as(
            r#"WITH former AS (
                   SELECT "_id",
                          COALESCE("hasAcceptedInvitation" AND "userId" = $2, false) AS "isTheirs"
                   FROM "TeamMember" WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE)
               UPDATE "TeamMember" m SET "hasAcceptedInvitation" = true,
               "invitationAcceptedAt" = now(), "userId" = $2, "updatedAt" = now(),
               "version" = m."version" + 1 FROM former WHERE m."_id" = former."_id"
               RETURNING m."projectId", former."isTheirs""#,
        )
        .bind(id)
        .bind(user)
        .fetch_optional(&mut *write)
        .await
        .map_err(failed)?;
        // A link that is opened again gives back nothing they took away since.
        if let Some((project, false)) = accepted {
            let memberships = [id];
            let set_up = accepted_invitations_on(&mut write, project, user, &memberships);
            set_up.await.map_err(failed)?;
        }
        write.commit().await.map_err(failed)?;
        if let Some((project, _)) = accepted {
            announce_update("TeamMember", &[id], &ACCEPTED_INVITATION_COLUMNS).await;
            self.milestones()
                .note_second_member_joined_in_background(project.to_string());
        }
        Ok(())
    }

    async fn find_pending_invitations(
        &self,
        email: &str,
    ) -> Result<Vec<InvitationRecord>, AuthError> {
        let sql = format!(
            r#"{INVITATION_QUERY} AND m."hasAcceptedInvitation" = false
               AND lower(COALESCE(u."email", m."inviteeEmail")) = $1 ORDER BY m."createdAt""#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(email.trim().to_lowercase())
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        rows.iter()
            .map(invitation_of)
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn projects_manage_sign_in(&self, projects: &HashSet<String>) -> Result<bool, AuthError> {
        self.pg_projects_manage_sign_in(projects).await
    }

    async fn find_user_sso_projects(
        &self,
        user_id: &str,
        limit: usize,
    ) -> Result<Vec<UserSsoProject>, AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT DISTINCT p."_id", p."name"
               FROM "TeamMember" tm
               INNER JOIN "Project" p ON p."_id" = tm."projectId" AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
               WHERE tm."userId" = $1
                 AND tm."hasAcceptedInvitation" = true
                 AND tm."deletedAt" IS NULL
                 AND (
                   EXISTS (
                     SELECT 1 FROM "ProjectSSO" s
                     WHERE s."projectId" = p."_id" AND s."isEnabled" = true AND s."deletedAt" IS NULL
                   )
                   OR EXISTS (
                     SELECT 1 FROM "ProjectOIDC" o
                     WHERE o."projectId" = p."_id" AND o."isEnabled" = true AND o."deletedAt" IS NULL
                   )
                 )
               ORDER BY p."name" ASC
               LIMIT $2"#,
        )
        .bind(user)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let project_id: Uuid = row.try_get("_id").map_err(failed)?;
            let project_name = text(&row, "name").map_err(failed)?;
            out.push(UserSsoProject {
                project_id: project_id.to_string(),
                project_name,
            });
        }
        Ok(out)
    }

    async fn find_sign_up_invitation_details(
        &self,
        user_id: &str,
    ) -> Result<Option<SignUpInvitationDetails>, AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT tm."projectId",
                      p."name" AS "projectName",
                      tm."hasAcceptedInvitation",
                      tm."inviteeName",
                      inv."name" AS "inviterName",
                      inv."email" AS "inviterEmail"
               FROM "TeamMember" tm
               INNER JOIN "Project" p ON p."_id" = tm."projectId" AND p."deletedAt" IS NULL
               LEFT JOIN "User" inv ON inv."_id" = tm."createdByUserId" AND inv."deletedAt" IS NULL
               WHERE tm."userId" = $1
                 AND tm."deletedAt" IS NULL
                 AND trim(COALESCE(p."name", '')) <> ''
               ORDER BY tm."hasAcceptedInvitation" ASC, tm."createdAt" DESC
               LIMIT 1"#,
        )
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let project_name = text(&row, "projectName")
            .map_err(failed)?
            .trim()
            .to_string();
        if project_name.is_empty() {
            return Ok(None);
        }
        let is_accepted = flag(&row, "hasAcceptedInvitation").map_err(failed)?;
        let invitee_name: Option<String> = row
            .try_get::<Option<String>, _>("inviteeName")
            .map_err(failed)?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let inviter_raw_name: Option<String> = row
            .try_get::<Option<String>, _>("inviterName")
            .map_err(failed)?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let inviter_raw_email: Option<String> = row
            .try_get::<Option<String>, _>("inviterEmail")
            .map_err(failed)?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Ok(Some(SignUpInvitationDetails {
            project_id: project_id.to_string(),
            project_name,
            inviter_name: inviter_raw_name.or(inviter_raw_email),
            invitee_name,
            is_accepted,
        }))
    }

    async fn save_email_verification_token(
        &self,
        record: EmailVerificationTokenRecord,
    ) -> Result<(), AuthError> {
        let (Some(token), Some(user)) = (id_of(&record.token), id_of(&record.user_id)) else {
            return Err(AuthError::BadData(
                "A verification link's token and account must be UUIDs.".to_string(),
            ));
        };
        sqlx::query(
            r#"INSERT INTO "EmailVerificationToken" ("_id", "userId", "email", "token",
               "expires", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, 1, $6, $7, now())
               ON CONFLICT ("token") DO UPDATE SET "userId" = EXCLUDED."userId",
               "email" = EXCLUDED."email", "expires" = EXCLUDED."expires",
               "version" = "EmailVerificationToken"."version" + 1, "updatedAt" = now()"#,
        )
        .bind(Uuid::new_v4())
        .bind(user)
        .bind(record.email.trim().to_lowercase())
        .bind(token)
        .bind(record.expires_at)
        .bind(SYSTEM_ACTOR)
        .bind(record.created_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn find_email_verification_token(
        &self,
        token: &str,
    ) -> Result<Option<EmailVerificationTokenRecord>, AuthError> {
        let Some(token) = id_of(token) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "token", "userId", "email", "expires", "createdAt"
               FROM "EmailVerificationToken" WHERE "token" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(token)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let read = |row: &PgRow| -> Result<EmailVerificationTokenRecord, sqlx::Error> {
            Ok(EmailVerificationTokenRecord {
                token: row.try_get::<Uuid, _>("token")?.to_string(),
                user_id: row.try_get::<Uuid, _>("userId")?.to_string(),
                email: row.try_get("email")?,
                expires_at: row.try_get("expires")?,
                created_at: row.try_get("createdAt")?,
            })
        };
        row.as_ref().map(read).transpose().map_err(failed)
    }

    async fn email_verification_send_times(
        &self,
        user_id: &str,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<DateTime<Utc>>, AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(Vec::new());
        };
        sqlx::query_scalar(
            r#"SELECT "createdAt" FROM "EmailVerificationToken" WHERE "userId" = $1
               AND "createdAt" >= $2 AND "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT $3"#,
        )
        .bind(user)
        .bind(since)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)
    }

    async fn delete_email_verification_token(&self, token: &str) -> Result<bool, AuthError> {
        delete_email_token(&self.pool, token).await
    }

    async fn discover_project_providers(
        &self,
        protocol: DiscoveredProtocol,
        domain: &str,
    ) -> Result<Vec<DiscoveredProvider>, AuthError> {
        self.pg_discover_project_providers(protocol, domain).await
    }

    async fn has_enabled_project_sso_providers(&self) -> Result<bool, AuthError> {
        self.pg_has_enabled_project_sso_providers().await
    }

    async fn find_project_name(&self, project_id: &str) -> Result<Option<String>, AuthError> {
        self.pg_find_project_name(project_id).await
    }

    async fn find_project_sign_in_rule(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectSignInRule>, AuthError> {
        self.pg_find_project_sign_in_rule(project_id).await
    }

    async fn list_global_providers_kept_to_attached_projects(
        &self,
    ) -> Result<HashSet<String>, AuthError> {
        self.pg_list_global_providers_kept_to_attached_projects()
            .await
    }

    async fn teams_of_other_projects(
        &self,
        provider_type: &str,
        provider_id: &str,
    ) -> Result<Vec<(String, i64)>, AuthError> {
        self.pg_teams_of_other_projects(provider_type, provider_id)
            .await
    }

    async fn list_global_saml_providers(&self) -> Result<Vec<SamlProviderConfig>, AuthError> {
        self.pg_list_global_saml_providers().await
    }

    async fn list_global_oidc_providers(&self) -> Result<Vec<OidcProviderConfig>, AuthError> {
        self.pg_list_global_oidc_providers().await
    }

    async fn list_scoped_saml_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<SamlProviderConfig>, AuthError> {
        self.pg_list_scoped_saml_providers(owner_id).await
    }

    async fn list_scoped_oidc_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<OidcProviderConfig>, AuthError> {
        self.pg_list_scoped_oidc_providers(owner_id).await
    }

    async fn find_saml_provider(&self, id: &str) -> Result<Option<SamlProviderConfig>, AuthError> {
        self.pg_find_saml_provider(id, ProviderUse::SignIn).await
    }

    async fn find_oidc_provider(&self, id: &str) -> Result<Option<OidcProviderConfig>, AuthError> {
        self.pg_find_oidc_provider(id, ProviderUse::SignIn).await
    }

    async fn find_saml_provider_to_sign_out(
        &self,
        id: &str,
    ) -> Result<Option<SamlProviderConfig>, AuthError> {
        self.pg_find_saml_provider(id, ProviderUse::SignOut).await
    }

    async fn find_oidc_provider_to_sign_out(
        &self,
        id: &str,
    ) -> Result<Option<OidcProviderConfig>, AuthError> {
        self.pg_find_oidc_provider(id, ProviderUse::SignOut).await
    }

    async fn find_oidc_name_claim(&self, id: &str) -> Result<Option<String>, AuthError> {
        self.pg_find_oidc_name_claim(id).await
    }

    async fn get_project_sso_binding(
        &self,
        provider_id: &str,
        user_id: &str,
    ) -> Result<Option<String>, AuthError> {
        self.pg_get_project_sso_binding(provider_id, user_id).await
    }

    async fn bind_project_sso_identity(
        &self,
        provider_id: &str,
        user_id: &str,
        object_id: &str,
    ) -> Result<bool, AuthError> {
        self.pg_bind_project_sso_identity(provider_id, user_id, object_id)
            .await
    }

    async fn has_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, AuthError> {
        self.pg_has_project_sso_consent(project_id, user_id).await
    }

    async fn grant_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<(), AuthError> {
        self.pg_grant_project_sso_consent(project_id, user_id).await
    }

    async fn valid_project_teams(&self, project_id: &str) -> Result<HashSet<String>, AuthError> {
        self.pg_valid_project_teams(project_id).await
    }

    async fn add_user_to_project_teams(
        &self,
        project_id: &str,
        user_id: &str,
        team_ids: &[String],
    ) -> Result<SsoTeamMembershipOutcome, AuthError> {
        self.pg_add_user_to_project_teams(project_id, user_id, team_ids)
            .await
    }

    async fn user_projects(&self, user_id: &str) -> Result<HashSet<String>, AuthError> {
        self.pg_user_projects(user_id).await
    }

    async fn is_user_managed_by_sso(&self, user: &UserRecord) -> Result<bool, AuthError> {
        self.pg_is_user_managed_by_sso(user).await
    }

    async fn has_any_membership(&self, user_id: &str) -> Result<bool, AuthError> {
        self.pg_has_any_membership(user_id).await
    }

    async fn has_any_project_membership(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, AuthError> {
        self.pg_has_any_project_membership(project_id, user_id)
            .await
    }

    async fn accept_pending_project_invitations(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, AuthError> {
        self.pg_accept_pending_project_invitations(project_id, user_id)
            .await
    }

    async fn find_reseller(&self, reseller_id: &str) -> Result<Option<ResellerRecord>, AuthError> {
        self.pg_find_reseller(reseller_id).await
    }

    async fn update_reseller_password(
        &self,
        reseller_id: &str,
        new_password: &str,
    ) -> Result<(), AuthError> {
        self.pg_update_reseller_password(reseller_id, new_password)
            .await
    }

    async fn find_status_page_master_password_hash(
        &self,
        status_page_id: &str,
    ) -> Result<Option<String>, AuthError> {
        self.pg_find_status_page_master_password_hash(status_page_id)
            .await
    }

    async fn find_private_resource(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceConfig>, AuthError> {
        self.pg_find_private_resource(kind, resource_id).await
    }

    async fn find_private_resource_details(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceDetails>, AuthError> {
        self.pg_find_private_resource_details(kind, resource_id)
            .await
    }

    async fn find_private_user_by_email(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        email: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        self.pg_find_private_user_by_email(kind, resource_id, email)
            .await
    }

    async fn find_private_user_by_id(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        self.pg_find_private_user_by_id(kind, user_id).await
    }

    async fn find_private_user_by_reset_token(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        self.pg_find_private_user_by_reset_token(kind, resource_id, token_hash)
            .await
    }

    async fn consume_private_user_magic_link(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        self.pg_consume_private_user_magic_link(kind, resource_id, token_hash, now)
            .await
    }

    async fn upsert_private_user(
        &self,
        user: PrivateUserRecord,
    ) -> Result<PrivateUserRecord, AuthError> {
        self.pg_upsert_private_user(user).await
    }

    async fn private_user_of_provider(
        &self,
        resource: &PrivateResourceConfig,
        email: &str,
    ) -> Result<PrivateUserRecord, AuthError> {
        self.pg_private_user_of_provider(resource, email).await
    }

    async fn keep_private_user_link(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
        link: PrivateUserLink,
        token_hash: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        self.pg_keep_private_user_link(kind, user_id, link, token_hash, expires_at)
            .await
    }

    async fn reset_private_user_password(
        &self,
        read: &PrivateUserRecord,
        hash: &str,
        salt: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        self.pg_reset_private_user_password(read, hash, salt).await
    }

    async fn upgrade_private_user_password_hash(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
        stored_hash: &str,
        stored_salt: Option<&str>,
        hash: &str,
        salt: &str,
    ) -> Result<(), AuthError> {
        self.pg_upgrade_private_user_password_hash(
            kind,
            user_id,
            stored_hash,
            stored_salt,
            hash,
            salt,
        )
        .await
    }

    async fn create_private_session(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        user_id: &str,
    ) -> Result<PrivateSessionRecord, AuthError> {
        self.create_private_session_with_sso(kind, resource_id, user_id, None)
            .await
    }

    async fn create_private_session_with_sso(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        user_id: &str,
        sso_binding: Option<PrivateSsoBinding>,
    ) -> Result<PrivateSessionRecord, AuthError> {
        self.pg_create_private_session(&CreatePrivateSessionInput {
            kind,
            resource_id: resource_id.to_string(),
            user_id: user_id.to_string(),
            sso_binding,
            sign_in: None,
            origin: None,
            client: PrivateSessionClient::default(),
        })
        .await
    }

    async fn create_private_session_with_options(
        &self,
        input: CreatePrivateSessionInput,
    ) -> Result<PrivateSessionRecord, AuthError> {
        self.pg_create_private_session(&input).await
    }

    async fn is_private_sign_in_sso_valid(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        sso_binding: Option<&PrivateSsoBinding>,
        issued_at: DateTime<Utc>,
    ) -> Result<bool, AuthError> {
        self.is_pg_private_sign_in_sso_valid(kind, resource_id, sso_binding, issued_at)
            .await
    }

    async fn find_live_private_session(
        &self,
        kind: PrivateResourceKind,
        refresh_token: &str,
    ) -> Result<Option<PrivateSessionRecord>, AuthError> {
        self.pg_find_live_private_session(kind, refresh_token).await
    }

    async fn renew_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        refresh_token: &str,
        client: &PrivateSessionClient,
    ) -> Result<Option<PrivateSessionRecord>, AuthError> {
        self.pg_renew_private_session(kind, session_id, refresh_token, client)
            .await
    }

    async fn end_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        reason: &str,
    ) -> Result<(), AuthError> {
        self.pg_end_private_session(kind, session_id, reason).await
    }

    async fn revoke_private_session(
        &self,
        session_id: &str,
        signed_out_from: Option<&str>,
    ) -> Result<bool, AuthError> {
        self.pg_revoke_private_session(session_id, signed_out_from)
            .await
    }
}
