//! Users, their sign-in methods and sessions, and API keys, over Node's
//! `User`, `File`, `UserTotpAuth`, `UserTwoFactorBackupCode`,
//! `UserWebAuthn`, `UserSession` and `ApiKey`: the `User` columns written as
//! ou-auth's `PgIdentityStore` writes them (the email lowercased, the slug
//! made once from the name, `version` moved on), so the reset page reads the
//! links the admin routes keep.
//!
//! A user's authenticator apps, backup codes and keys are rows of their own,
//! kept to what the record lists: the ones it no longer lists are deleted, a
//! backup code it no longer lists among the unused ones too. The codes'
//! moment is the newest code's `createdAt`. Their profile picture is a
//! `File` row `profilePictureId` names.
//!
//! The sessions a user signed in to without SSO are their live `UserSession`
//! rows that are not an SSO sign-in (`UserSessionService.getSessionKindSql`);
//! explicit `end_sessions_without_sso` and `end_user_sessions_without_sso`
//! calls revoke them without touching `User` or `File` rows, whereas
//! `upsert_user` never implicitly revokes sessions. A clear of somebody's
//! saved settings ends theirs in the same write.
//!
//! What one action changes of an account is written by `change_account`
//! (`account_changes`): the columns and rows the action is about, as somebody
//! else may have changed the rest since the account was read. `upsert_user`
//! writes the whole account.
//! Whether a user can sign in on their own is whether they have a password, a
//! passkey or security key, or an authenticator app. Not in Node's tables, so
//! answered as `UserRecord::new` holds it and never written: whether an
//! administrator requires them to use two-factor authentication (the
//! server's `requireTwoFactorAuthForMasterAdmins` decides that for master
//! admins) and whether they asked for fewer routine emails (Node keeps that
//! per project, in `UserNotificationSetting`).
//!
//! An API key without an end is kept with Node's furthest date (its
//! `expiresAt` must hold one) and read back without one.

use super::{at, failed, flag, id_of, ms_of, nonempty, text, uuid_text, PgCoreStore, SYSTEM_ACTOR};
use crate::state::{
    AccountChange, ApiKeyRecord, PasswordRehash, ProfilePicture, SettingsStore, UserRecord,
    UserStore, UserTotpAuthenticator, UserWebAuthnCredential,
};
use crate::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_auth::account_mail::{JobOf, SpentBackupCode};
use ou_auth::crypto_tokens::totp_otp_url;
use ou_auth::session_audit::{SessionAudit, SessionKind};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::settling_credentials::{is_settling, TOTP_SECRETS_MIGRATION};
use ou_db_pg::{AccessChange, SignInSettingsClearedAudit, Slug};
use sqlx::postgres::PgRow;
use sqlx::{PgExecutor, Row};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

mod account_changes;

/// What `revokedReason` holds for a session ended because it was signed in
/// without SSO (`SESSION_END_REVOKED_REASONS[SignedInWithoutSso]`).
pub const SIGNED_IN_WITHOUT_SSO_REASON: &str = "Signed in without SSO";

/// What `revokedReason` holds for a session ended because an admin cleared the
/// person's saved sign-in settings (`SESSION_END_CAUSE_REVOKED_REASONS[SignInSettingsCleared]`).
pub const SIGN_IN_SETTINGS_CLEARED_REASON: &str = "Sign-in settings cleared by admin";

/// What `revokedReason` holds for a session ended after too many wrong
/// attempts to confirm it was its owner's.
pub const REAUTHENTICATION_FAILED_REASON: &str = "Too many failed re-authentications";

/// The `expiresAt` of an API key that does not end: 9999-12-31T23:59:59Z.
pub const API_KEY_WITHOUT_END_MS: i64 = 253_402_300_799_000;

/// A live session that did not sign in with SSO, as `getSessionKindSql(false)`
/// and `getLiveSessionsQuery` select it.
const LIVE_SESSION_WITHOUT_SSO: &str = r#"s."isRevoked" = false AND s."refreshTokenExpiresAt" > now()
    AND (s."additionalInfo" ->> 'isGlobalLogin') IS DISTINCT FROM 'false' AND s."deletedAt" IS NULL"#;

/// Non-master-admin, non-deleted users who still have any local sign-in setting
/// saved, matching Node's `COVERED_PEOPLE_WITH_SETTINGS_SQL`.
const COVERED_PEOPLE_WITH_SETTINGS_SQL: &str = r#"u."isMasterAdmin" = false
    AND u."deletedAt" IS NULL
    AND (
        u."password" IS NOT NULL
        OR u."enableTwoFactorAuth" = true
        OR (u."resetPasswordToken" IS NOT NULL AND u."resetPasswordExpires" > now())
        OR EXISTS (SELECT 1 FROM "UserTotpAuth" app WHERE app."userId" = u."_id" AND app."deletedAt" IS NULL)
        OR EXISTS (SELECT 1 FROM "UserWebAuthn" key WHERE key."userId" = u."_id" AND key."deletedAt" IS NULL)
        OR EXISTS (SELECT 1 FROM "UserTwoFactorBackupCode" code WHERE code."userId" = u."_id" AND code."usedAt" IS NULL AND code."deletedAt" IS NULL)
    )"#;

/// Exact 33 routine email event types (`ROUTINE_EMAIL_EVENT_TYPES`).
pub(crate) const ROUTINE_EMAIL_EVENT_TYPES: [&str; 33] = [
    "Send incident note posted notification when I am the owner of the incident",
    "Send alert note posted notification when I am the owner of the alert",
    "Send incident episode note posted notification when I am the owner of the incident episode",
    "Send alert episode note posted notification when I am the owner of the alert episode",
    "Send event note posted notification when I am the owner of the event",
    "Send notification when I am added as a owner to the incident",
    "Send notification when I am added as a owner to the alert",
    "Send notification when I am added as a owner to the incident episode",
    "Send notification when I am added as a owner to the alert episode",
    "Send notification when I am added as a owner to the monitor",
    "Send notification when I am added as a owner to the SLO",
    "Send notification when I am added as a owner to the probe",
    "Send notification when I am added as a owner to the AI agent",
    "Send notification when I am added as a owner to the status page",
    "Send notification when I am added as a owner to the event",
    "Send notification when I am added as an owner of a table",
    "Send notification when I am added as an owner of a pipeline",
    "Send notification when I am added as an owner of a data store",
    "Send notification when I am added as an owner of a service or infrastructure",
    "Send notification when I am added as an owner of a dashboard",
    "Send notification when I am added as an owner of a workflow",
    "Send notification when I am added as an owner of a runbook",
    "Send notification when I am added as an owner of a runner",
    "Send notification when I am added as an owner of a monitor group",
    "Send notification when I am added as an owner of an on-call policy",
    "Send notification when I am added as an owner of an on-call schedule",
    "Send notification when I am added as an owner of an incoming call policy",
    "Send notification when a new incident is added to an incident episode I own",
    "Send notification when a new alert is added to an alert episode I own",
    "When user is added to on-call policy",
    "When user is removed from on-call policy",
    "Send monitor created notification when I am the owner of the monitor",
    "Send status page created notification when I am the owner of the status page",
];

const SELECT_USERS: &str = r#"SELECT u."_id", u."email", u."name", u."timezone",
    u."clockFormat", u."language", u."companyName",
    u."isMasterAdmin", u."isEmailVerified", u."password", u."passwordSalt", u."isPasswordGenerated",
    u."enableTwoFactorAuth", u."webauthnRegistrationChallenge", u."resetPasswordToken",
    u."resetPasswordExpires", u."magicLinkToken", u."magicLinkExpires"
    FROM "User" u WHERE u."deletedAt" IS NULL"#;

fn user_from(row: &PgRow) -> Result<(Uuid, UserRecord), sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    let mut user = UserRecord::new(id.to_string(), text(row, "email")?, text(row, "name")?);
    user.timezone = row.try_get("timezone")?;
    user.clock_format = row.try_get("clockFormat")?;
    user.language = row.try_get("language")?;
    user.company_name = row.try_get("companyName")?;
    user.is_master_admin = flag(row, "isMasterAdmin")?;
    user.is_email_verified = flag(row, "isEmailVerified")?;
    user.password_hash = row.try_get("password")?;
    user.password_salt = row.try_get("passwordSalt")?;
    user.is_password_generated = flag(row, "isPasswordGenerated")?;
    user.enable_two_factor_auth = flag(row, "enableTwoFactorAuth")?;
    user.pending_webauthn_challenge = row.try_get("webauthnRegistrationChallenge")?;
    user.reset_password_token_hash = row.try_get("resetPasswordToken")?;
    user.reset_password_expires_at_ms = ms_of(row, "resetPasswordExpires")?;
    user.magic_link_token_hash = row.try_get("magicLinkToken")?;
    user.magic_link_expires_at_ms = ms_of(row, "magicLinkExpires")?;
    Ok((id, user))
}

fn totp_from(row: &PgRow) -> Result<(Uuid, UserTotpAuthenticator), sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    Ok((
        row.try_get("userId")?,
        UserTotpAuthenticator {
            id: id.to_string(),
            name: text(row, "name")?,
            secret: text(row, "twoFactorSecret")?,
            is_verified: flag(row, "isVerified")?,
        },
    ))
}

fn key_from(row: &PgRow) -> Result<(Uuid, UserWebAuthnCredential), sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    let transports: Vec<String> = row
        .try_get::<Option<String>, _>("transports")?
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let created: DateTime<Utc> = row.try_get("createdAt")?;
    Ok((
        row.try_get("userId")?,
        UserWebAuthnCredential {
            id: id.to_string(),
            name: text(row, "name")?,
            created_at_ms: created.timestamp_millis(),
            credential_id: text(row, "credentialId")?,
            public_key: text(row, "publicKey")?,
            counter: text(row, "counter")?.trim().parse().unwrap_or(0),
            is_passkey: row.try_get("isPasskey")?,
            transports,
            is_verified: flag(row, "isVerified")?,
        },
    ))
}

fn api_key_from(row: &PgRow) -> Result<ApiKeyRecord, sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    Ok(ApiKeyRecord {
        id: id.to_string(),
        project_id: uuid_text(row, "projectId")?.unwrap_or_default(),
        name: text(row, "name")?,
        key_hash: text(row, "apiKey")?,
        api_key_hint: text(row, "apiKeyHint")?,
        expires_at_ms: ms_of(row, "expiresAt")?.filter(|ms| *ms < API_KEY_WITHOUT_END_MS),
    })
}

/// Ends every live session of `user`, saying `reason`: which ones, newest first.
async fn end_all_sessions(
    executor: impl PgExecutor<'_>,
    user: Uuid,
    reason: &str,
) -> Result<Vec<String>, DomainError> {
    sqlx::query_scalar(
        r#"WITH ended AS (
             UPDATE "UserSession" s
             SET "isRevoked" = true, "revokedAt" = now(), "revokedReason" = $2,
                 "version" = s."version" + 1, "updatedAt" = now()
             WHERE s."userId" = $1 AND s."isRevoked" = false
               AND s."refreshTokenExpiresAt" > now() AND s."deletedAt" IS NULL
             RETURNING s."_id", s."createdAt"
           )
           SELECT "_id"::text FROM ended ORDER BY "createdAt" DESC, "_id" ASC"#,
    )
    .bind(user)
    .bind(reason)
    .fetch_all(executor)
    .await
    .map_err(failed)
}

/// Ends every live session of `user` that they did not sign in to with SSO, as
/// their saved sign-in settings are cleared: which ones, newest first.
async fn end_sessions_without_sso_of(
    executor: impl PgExecutor<'_>,
    user: Uuid,
) -> Result<Vec<String>, DomainError> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"WITH ended AS (
               UPDATE "UserSession" s
               SET "isRevoked" = true,
                   "revokedAt" = now(),
                   "revokedReason" = $2,
                   "version" = s."version" + 1,
                   "updatedAt" = now()
               WHERE s."userId" = $1
                 AND {LIVE_SESSION_WITHOUT_SSO}
               RETURNING s."_id", s."createdAt"
           )
           SELECT "_id"::text FROM ended ORDER BY "createdAt" DESC, "_id" ASC"#
    )))
    .bind(user)
    .bind(SIGN_IN_SETTINGS_CLEARED_REASON)
    .fetch_all(executor)
    .await
    .map_err(failed)
}

impl PgCoreStore {
    /// Announces the sessions `ended` - those a write just ended, in its
    /// order - to every server, as Node's `UserSessionService.onUpdateSuccess`
    /// does (`endSessionsEverywhere`): nothing when it ended none. Then each
    /// end goes into the audit log, with why it ended.
    async fn announce_sessions_ended(&self, ended: Vec<String>) {
        if ended.is_empty() {
            return;
        }
        let ids: Vec<Uuid> = ended.iter().filter_map(|id| id_of(id)).collect();
        if let Some(announcer) = &self.access_changes {
            let change = AccessChange::SessionsEnded {
                user_id: None,
                session_ids: Some(ended),
            };
            announcer.announce(change).await;
        }
        if let Some(recorder) = &self.audit {
            SessionAudit::new(self.pool.clone(), Arc::clone(recorder))
                .ended(SessionKind::User, &ids, None)
                .await;
        }
    }

    /// The users `rows` hold, each with its sign-in methods and the count of
    /// its live sessions without SSO.
    async fn users_from(&self, rows: Vec<PgRow>) -> Result<Vec<UserRecord>, DomainError> {
        let mut users = Vec::with_capacity(rows.len());
        for row in &rows {
            users.push(user_from(row).map_err(failed)?);
        }
        let ids: Vec<Uuid> = users.iter().map(|(id, _)| *id).collect();
        let apps = sqlx::query(
            r#"SELECT "_id", "userId", "name", "twoFactorSecret", "isVerified" FROM "UserTotpAuth"
               WHERE "userId" = ANY($1) AND "deletedAt" IS NULL ORDER BY "createdAt", "_id""#,
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut apps_of: HashMap<Uuid, Vec<UserTotpAuthenticator>> = HashMap::new();
        for row in &apps {
            let (user, mut app) = totp_from(row).map_err(failed)?;
            app.secret = self.read_stored(&app.secret);
            apps_of.entry(user).or_default().push(app);
        }
        let codes = sqlx::query(
            r#"SELECT "userId", "codeHash", "usedAt", "createdAt" FROM "UserTwoFactorBackupCode"
               WHERE "userId" = ANY($1) AND "deletedAt" IS NULL ORDER BY "createdAt", "_id""#,
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        // When each person's codes were made, total count, and those not used yet.
        let mut codes_of: HashMap<Uuid, (Option<i64>, usize, Vec<String>)> = HashMap::new();
        for row in &codes {
            let user: Uuid = row.try_get("userId").map_err(failed)?;
            let made = ms_of(row, "createdAt").map_err(failed)?;
            let unused = ms_of(row, "usedAt").map_err(failed)?.is_none();
            let hash = text(row, "codeHash").map_err(failed)?;
            let kept = codes_of.entry(user).or_default();
            kept.0 = kept.0.max(made);
            kept.1 += 1;
            kept.2.extend(unused.then_some(hash));
        }
        let keys = sqlx::query(
            r#"SELECT "_id", "userId", "name", "createdAt", "credentialId", "publicKey", "counter",
               "isPasskey", "transports", "isVerified" FROM "UserWebAuthn"
               WHERE "userId" = ANY($1) AND "deletedAt" IS NULL ORDER BY "createdAt", "_id""#,
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut keys_of: HashMap<Uuid, Vec<UserWebAuthnCredential>> = HashMap::new();
        for row in &keys {
            let (user, key) = key_from(row).map_err(failed)?;
            keys_of.entry(user).or_default().push(key);
        }
        let sessions = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT s."userId", COUNT(*)::bigint AS "sessions" FROM "UserSession" s
               WHERE s."userId" = ANY($1) AND {LIVE_SESSION_WITHOUT_SSO} GROUP BY s."userId""#
        )))
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut sessions_of: HashMap<Uuid, i64> = HashMap::new();
        for row in &sessions {
            let user: Uuid = row.try_get("userId").map_err(failed)?;
            sessions_of.insert(user, row.try_get("sessions").map_err(failed)?);
        }
        let routine_rows = sqlx::query(
            r#"SELECT "userId", COUNT(DISTINCT "eventType")::bigint AS "offCount"
               FROM "UserNotificationSetting"
               WHERE "userId" = ANY($1)
                 AND "deletedAt" IS NULL
                 AND "alertByEmail" = false
                 AND "eventType" = ANY($2)
               GROUP BY "userId""#,
        )
        .bind(&ids)
        .bind(ROUTINE_EMAIL_EVENT_TYPES.as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut reduced_routine_users: HashMap<Uuid, bool> = HashMap::new();
        for row in &routine_rows {
            let user: Uuid = row.try_get("userId").map_err(failed)?;
            let count: i64 = row.try_get("offCount").map_err(failed)?;
            reduced_routine_users.insert(user, count > 0);
        }
        Ok(users
            .into_iter()
            .map(|(id, mut user)| {
                user.totp_authenticators = apps_of.remove(&id).unwrap_or_default();
                let (made, total_codes, unused) = codes_of.remove(&id).unwrap_or_default();
                user.backup_codes_generated_at_ms = made;
                user.backup_codes_total_count = total_codes;
                user.backup_code_hashes = unused;
                user.webauthn_credentials = keys_of.remove(&id).unwrap_or_default();
                let live = sessions_of.remove(&id).unwrap_or(0);
                user.sessions_without_sso = u32::try_from(live).unwrap_or(u32::MAX);
                user.reduce_routine_emails = reduced_routine_users.remove(&id).unwrap_or(false);
                user.has_local_sign_in = user.password_hash.is_some()
                    || !user.webauthn_credentials.is_empty()
                    || !user.totp_authenticators.is_empty();
                user
            })
            .collect())
    }

    /// Points `user`'s `profilePictureId` at a `File` holding `bytes`, made
    /// when it holds other bytes, or at none.
    async fn write_picture(
        &self,
        user: Uuid,
        picture: Option<(&[u8], &str)>,
    ) -> Result<(), DomainError> {
        let Some((bytes, mime)) = picture else {
            sqlx::query(
                r#"UPDATE "User" SET "profilePictureId" = NULL WHERE "_id" = $1
                   AND "profilePictureId" IS NOT NULL"#,
            )
            .bind(user)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
            return Ok(());
        };
        let same: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "User" u JOIN "File" f ON f."_id" = u."profilePictureId"
               WHERE u."_id" = $1 AND f."file" = $2 AND f."fileType" = $3)"#,
        )
        .bind(user)
        .bind(bytes)
        .bind(mime)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        if same {
            return Ok(());
        }
        let file = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "File" ("_id", "file", "name", "fileType", "slug", "isPublic",
               "createdByUserId", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'profile-picture', $3, $4, true, $5, 1, now(), now())"#,
        )
        .bind(file)
        .bind(bytes)
        .bind(mime)
        .bind(Slug::get_slug("profile-picture", Some(100)))
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        sqlx::query(r#"UPDATE "User" SET "profilePictureId" = $2 WHERE "_id" = $1"#)
            .bind(user)
            .bind(file)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    /// Keeps `user`'s authenticator apps, unused backup codes and keys to
    /// what `record` lists.
    async fn write_sign_in_methods(
        &self,
        user: Uuid,
        record: &UserRecord,
    ) -> Result<(), DomainError> {
        let apps: Vec<Uuid> = record
            .totp_authenticators
            .iter()
            .filter_map(|a| id_of(&a.id))
            .collect();
        sqlx::query(r#"DELETE FROM "UserTotpAuth" WHERE "userId" = $1 AND NOT ("_id" = ANY($2))"#)
            .bind(user)
            .bind(&apps)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        let is_settling = !record.totp_authenticators.is_empty()
            && is_settling(&self.pool, TOTP_SECRETS_MIGRATION)
                .await
                .map_err(failed)?;
        for app in &record.totp_authenticators {
            let Some(id) = id_of(&app.id) else { continue };
            let otp_url = if app.is_verified {
                String::new()
            } else {
                totp_otp_url(&app.secret, &record.email.trim().to_ascii_lowercase())
            };
            let (stored_secret, stored_otp_url) = if is_settling {
                (app.secret.clone(), otp_url)
            } else {
                (
                    self.encrypt_stored(&app.secret),
                    self.encrypt_stored(&otp_url),
                )
            };
            // The secret of one there is stays: it never changes, and reads as empty while the key
            // it was encrypted with is away.
            sqlx::query(
                r#"INSERT INTO "UserTotpAuth" ("_id", "userId", "name", "twoFactorSecret",
                   "twoFactorOtpUrl", "isVerified", "version", "createdByActorType", "createdAt",
                   "updatedAt") VALUES ($1, $2, $3, $4, $5, $6, 1, $7, now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "twoFactorOtpUrl" = CASE WHEN EXCLUDED."isVerified" THEN ''
                       ELSE "UserTotpAuth"."twoFactorOtpUrl" END,
                   "isVerified" = EXCLUDED."isVerified",
                   "version" = "UserTotpAuth"."version" + 1, "updatedAt" = now()
                   WHERE "UserTotpAuth"."userId" = EXCLUDED."userId"
                   AND ("UserTotpAuth"."name", "UserTotpAuth"."isVerified") IS DISTINCT FROM
                   (EXCLUDED."name", EXCLUDED."isVerified")"#,
            )
            .bind(id)
            .bind(user)
            .bind(&app.name)
            .bind(&stored_secret)
            .bind(&stored_otp_url)
            .bind(app.is_verified)
            .bind(SYSTEM_ACTOR)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        }
        if record.backup_code_hashes.is_empty() && record.backup_codes_total_count == 0 {
            sqlx::query(r#"DELETE FROM "UserTwoFactorBackupCode" WHERE "userId" = $1"#)
                .bind(user)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
        } else if record.backup_codes_total_count <= record.backup_code_hashes.len() {
            // Fresh generation or regeneration (Node's `hardDeleteBy({ userId })`):
            // remove ALL prior backup code rows including spent (`usedAt IS NOT NULL`) ones
            // so total/unused counts reset cleanly to the new batch size.
            sqlx::query(
                r#"DELETE FROM "UserTwoFactorBackupCode" WHERE "userId" = $1
                   AND ("usedAt" IS NOT NULL OR NOT ("codeHash" = ANY($2)))"#,
            )
            .bind(user)
            .bind(&record.backup_code_hashes)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        } else {
            sqlx::query(
                r#"DELETE FROM "UserTwoFactorBackupCode" WHERE "userId" = $1 AND "usedAt" IS NULL
                   AND NOT ("codeHash" = ANY($2))"#,
            )
            .bind(user)
            .bind(&record.backup_code_hashes)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        }
        let made = record
            .backup_codes_generated_at_ms
            .and_then(at)
            .unwrap_or_else(Utc::now);
        for hash in &record.backup_code_hashes {
            sqlx::query(
                r#"INSERT INTO "UserTwoFactorBackupCode" ("_id", "userId", "codeHash", "version",
                   "createdByActorType", "createdAt", "updatedAt")
                   SELECT $1, $2, $3::text, 1, $4, $5, $5 WHERE NOT EXISTS (SELECT 1 FROM
                   "UserTwoFactorBackupCode" WHERE "userId" = $2 AND "codeHash" = $3
                   AND "usedAt" IS NULL AND "deletedAt" IS NULL)"#,
            )
            .bind(Uuid::new_v4())
            .bind(user)
            .bind(hash)
            .bind(SYSTEM_ACTOR)
            .bind(made)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        }
        let keys: Vec<Uuid> = record
            .webauthn_credentials
            .iter()
            .filter_map(|k| id_of(&k.id))
            .collect();
        sqlx::query(r#"DELETE FROM "UserWebAuthn" WHERE "userId" = $1 AND NOT ("_id" = ANY($2))"#)
            .bind(user)
            .bind(&keys)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        for key in &record.webauthn_credentials {
            let Some(id) = id_of(&key.id) else { continue };
            sqlx::query(
                r#"INSERT INTO "UserWebAuthn" ("_id", "userId", "name", "credentialId", "publicKey",
                   "counter", "transports", "isVerified", "isPasskey", "version",
                   "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, $10, $11, $11)
                   ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "credentialId" = EXCLUDED."credentialId", "publicKey" = EXCLUDED."publicKey",
                   "counter" = EXCLUDED."counter", "transports" = EXCLUDED."transports",
                   "isVerified" = EXCLUDED."isVerified", "isPasskey" = EXCLUDED."isPasskey",
                   "version" = "UserWebAuthn"."version" + 1, "updatedAt" = now()
                   WHERE "UserWebAuthn"."userId" = EXCLUDED."userId"
                   AND ("UserWebAuthn"."name", "UserWebAuthn"."credentialId",
                   "UserWebAuthn"."publicKey", "UserWebAuthn"."counter", "UserWebAuthn"."transports",
                   "UserWebAuthn"."isVerified", "UserWebAuthn"."isPasskey") IS DISTINCT FROM
                   (EXCLUDED."name", EXCLUDED."credentialId", EXCLUDED."publicKey",
                   EXCLUDED."counter", EXCLUDED."transports", EXCLUDED."isVerified",
                   EXCLUDED."isPasskey")"#,
            )
            .bind(id)
            .bind(user)
            .bind(&key.name)
            .bind(&key.credential_id)
            .bind(&key.public_key)
            .bind(key.counter.to_string())
            .bind(serde_json::to_string(&key.transports).unwrap_or_default())
            .bind(key.is_verified)
            .bind(key.is_passkey)
            .bind(SYSTEM_ACTOR)
            .bind(at(key.created_at_ms).unwrap_or_else(Utc::now))
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        }
        Ok(())
    }
}

#[async_trait]
impl UserStore for PgCoreStore {
    async fn record_sign_in_settings_cleared(&self, events: &[SignInSettingsClearedAudit]) {
        if let Some(audit) = self.audit.as_ref().filter(|_| !events.is_empty()) {
            audit.record_sign_in_settings_cleared(events).await;
        }
    }

    async fn get_user(&self, user_id: &str) -> Result<Option<UserRecord>, DomainError> {
        let Some(id) = id_of(user_id) else {
            return Ok(None);
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{SELECT_USERS} AND u."_id" = $1"#
        )))
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(self.users_from(rows).await?.pop())
    }

    async fn profile_picture(&self, user_id: &str) -> Result<Option<ProfilePicture>, DomainError> {
        let Some(id) = id_of(user_id) else {
            return Ok(None);
        };
        let file: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT f."_id" FROM "User" u
               JOIN "File" f ON f."_id" = u."profilePictureId" AND f."deletedAt" IS NULL
                   AND f."createdByUserId" = u."_id"
               WHERE u."_id" = $1 AND u."deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some(file) = file else {
            return Ok(None);
        };
        let file = self.get_file_by_id(&file.to_string()).await?;
        Ok(file.map(|file| ProfilePicture {
            bytes: file.bytes,
            mime_type: Some(file.mime_type),
        }))
    }

    async fn list_users(&self) -> Result<Vec<UserRecord>, DomainError> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{SELECT_USERS} ORDER BY u."createdAt", u."_id""#
        )))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        self.users_from(rows).await
    }

    async fn upsert_user(&self, user: UserRecord) -> Result<(), DomainError> {
        let id = id_of(&user.id)
            .ok_or_else(|| DomainError::BadData("A user's ID must be a UUID.".to_string()))?;
        let email = user.email.trim().to_ascii_lowercase();
        let slug = Slug::get_slug(nonempty(&user.name).unwrap_or("user"), Some(100));
        sqlx::query(
            r#"INSERT INTO "User" AS u ("_id", "email", "name", "slug", "timezone", "companyName",
               "isMasterAdmin", "password", "passwordSalt", "isPasswordGenerated",
               "enableTwoFactorAuth", "webauthnRegistrationChallenge", "resetPasswordToken",
               "resetPasswordExpires", "magicLinkToken", "magicLinkExpires", "isEmailVerified",
               "isBlocked", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
               false, 1, $18, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "email" = EXCLUDED."email",
               "name" = EXCLUDED."name", "timezone" = EXCLUDED."timezone",
               "companyName" = EXCLUDED."companyName", "isMasterAdmin" = EXCLUDED."isMasterAdmin",
               "isEmailVerified" = EXCLUDED."isEmailVerified",
               "password" = EXCLUDED."password", "passwordSalt" = EXCLUDED."passwordSalt",
               "isPasswordGenerated" = EXCLUDED."isPasswordGenerated",
               "enableTwoFactorAuth" = EXCLUDED."enableTwoFactorAuth",
               "webauthnRegistrationChallenge" = EXCLUDED."webauthnRegistrationChallenge",
               "webauthnRegistrationChallengeExpiresAt" = CASE
                 WHEN EXCLUDED."webauthnRegistrationChallenge" IS NULL THEN NULL
                 ELSE u."webauthnRegistrationChallengeExpiresAt" END,
               "resetPasswordToken" = EXCLUDED."resetPasswordToken",
               "resetPasswordExpires" = EXCLUDED."resetPasswordExpires",
               "magicLinkToken" = EXCLUDED."magicLinkToken",
               "magicLinkExpires" = EXCLUDED."magicLinkExpires",
               "version" = u."version" + 1, "updatedAt" = now()"#,
        )
        .bind(id)
        .bind(&email)
        .bind(nonempty(&user.name))
        .bind(&slug)
        .bind(&user.timezone)
        .bind(&user.company_name)
        .bind(user.is_master_admin)
        .bind(&user.password_hash)
        .bind(&user.password_salt)
        .bind(user.is_password_generated)
        .bind(user.enable_two_factor_auth)
        .bind(&user.pending_webauthn_challenge)
        .bind(&user.reset_password_token_hash)
        .bind(user.reset_password_expires_at_ms.and_then(at))
        .bind(&user.magic_link_token_hash)
        .bind(user.magic_link_expires_at_ms.and_then(at))
        .bind(user.is_email_verified)
        .bind(SYSTEM_ACTOR)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        let picture = user.profile_picture_bytes.as_deref().map(|bytes| {
            (
                bytes,
                user.profile_picture_mime.as_deref().unwrap_or("image/png"),
            )
        });
        self.write_picture(id, picture).await?;
        self.write_sign_in_methods(id, &user).await?;
        Ok(())
    }

    async fn change_account(
        &self,
        user_id: &str,
        change: AccountChange<'_>,
    ) -> Result<bool, DomainError> {
        self.change_account_and_tell(user_id, change, None).await
    }

    async fn change_account_and_tell(
        &self,
        user_id: &str,
        change: AccountChange<'_>,
        told: Option<&JobWithRecord>,
    ) -> Result<bool, DomainError> {
        let Some(id) = id_of(user_id) else {
            return Ok(false);
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        if !account_changes::write(&mut write, id, change).await? {
            return Ok(false);
        }
        let ended = match change {
            AccountChange::Password { reason, .. } => {
                end_all_sessions(&mut *write, id, reason).await?
            }
            _ => Vec::new(),
        };
        if let Some(job) = told {
            job.queue_on(&mut write).await.map_err(failed)?;
        }
        write.commit().await.map_err(failed)?;
        self.announce_sessions_ended(ended).await;
        Ok(true)
    }

    async fn clear_saved_settings_and_tell(
        &self,
        user_id: &str,
        is_master_admin_included: bool,
        told: Option<&JobWithRecord>,
    ) -> Result<Option<u32>, DomainError> {
        let Some(id) = id_of(user_id) else {
            return Ok(None);
        };
        let everything_saved = AccountChange::SavedSettingsCleared {
            is_master_admin_included,
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        if !account_changes::write(&mut write, id, everything_saved).await? {
            return Ok(None);
        }
        let ended = end_sessions_without_sso_of(&mut *write, id).await?;
        if let Some(job) = told {
            job.queue_on(&mut write).await.map_err(failed)?;
        }
        write.commit().await.map_err(failed)?;
        let count = u32::try_from(ended.len()).unwrap_or(u32::MAX);
        self.announce_sessions_ended(ended).await;
        Ok(Some(count))
    }

    async fn find_totp_authenticator(
        &self,
        authenticator_id: &str,
    ) -> Result<Option<(UserRecord, UserTotpAuthenticator)>, DomainError> {
        let Some(id) = id_of(authenticator_id) else {
            return Ok(None);
        };
        let owner: Option<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "userId" FROM "UserTotpAuth" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some(owner) = owner.flatten() else {
            return Ok(None);
        };
        let id = id.to_string();
        Ok(self.get_user(&owner.to_string()).await?.and_then(|user| {
            let app = user
                .totp_authenticators
                .iter()
                .find(|a| a.id == id)
                .cloned();
            app.map(|app| (user, app))
        }))
    }

    async fn consume_backup_code(
        &self,
        user_id: &str,
        code_hash: &str,
    ) -> Result<bool, DomainError> {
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
    ) -> Result<Option<SpentBackupCode>, DomainError> {
        let Some(user) = id_of(user_id) else {
            return Ok(None);
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        // `UserTwoFactorBackupCodeService`: one conditional update, so of two
        // sign-ins with one code only one spends it.
        let done = sqlx::query(
            r#"UPDATE "UserTwoFactorBackupCode" SET "usedAt" = now(), "updatedAt" = now(),
               "version" = "version" + 1 WHERE "_id" = (SELECT "_id" FROM "UserTwoFactorBackupCode"
               WHERE "userId" = $1 AND "codeHash" = $2 AND "usedAt" IS NULL AND "deletedAt" IS NULL
               LIMIT 1) AND "usedAt" IS NULL"#,
        )
        .bind(user)
        .bind(code_hash)
        .execute(&mut *write)
        .await
        .map_err(failed)?;
        if done.rows_affected() != 1 {
            return Ok(None);
        }
        let left: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "UserTwoFactorBackupCode"
               WHERE "userId" = $1 AND "usedAt" IS NULL AND "deletedAt" IS NULL"#,
        )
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

    async fn set_webauthn_counter(
        &self,
        user_id: &str,
        credential_id: &str,
        counter: u32,
    ) -> Result<(), DomainError> {
        let (Some(user), Some(key)) = (id_of(user_id), id_of(credential_id)) else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "UserWebAuthn" SET "counter" = $3, "updatedAt" = now(),
               "version" = "version" + 1 WHERE "_id" = $2 AND "userId" = $1"#,
        )
        .bind(user)
        .bind(key)
        .bind(counter.to_string())
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn revoke_live_session(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<bool, DomainError> {
        self.revoke_live_session_and_tell(user_id, session_id, None)
            .await
    }

    async fn revoke_live_session_and_tell(
        &self,
        user_id: &str,
        session_id: &str,
        told: Option<&JobWithRecord>,
    ) -> Result<bool, DomainError> {
        let (Some(user), Some(session)) = (id_of(user_id), id_of(session_id)) else {
            return Ok(false);
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        // `UserSessionService.revokeLiveSessionOfUser` with cause
        // `ReauthenticationFailed`, the one caller this method has.
        let ended: Vec<String> = sqlx::query_scalar(
            r#"UPDATE "UserSession" SET "isRevoked" = true, "revokedAt" = now(),
               "revokedReason" = $3, "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $2 AND "userId" = $1 AND "isRevoked" = false
               AND "deletedAt" IS NULL RETURNING "_id"::text"#,
        )
        .bind(user)
        .bind(session)
        .bind(REAUTHENTICATION_FAILED_REASON)
        .fetch_all(&mut *write)
        .await
        .map_err(failed)?;
        let was_live = !ended.is_empty();
        if let Some(job) = told.filter(|_| was_live) {
            job.queue_on(&mut write).await.map_err(failed)?;
        }
        write.commit().await.map_err(failed)?;
        self.announce_sessions_ended(ended).await;
        Ok(was_live)
    }

    async fn count_people_with_sessions_without_sso(&self) -> Result<usize, DomainError> {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(DISTINCT s."userId")::bigint
               FROM "UserSession" s
               INNER JOIN "User" u ON u."_id" = s."userId"
               WHERE u."deletedAt" IS NULL
                 AND u."isMasterAdmin" = false
                 AND {LIVE_SESSION_WITHOUT_SSO}"#
        )))
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    async fn end_sessions_without_sso(&self) -> Result<u32, DomainError> {
        let ended: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"WITH ended AS (
                   UPDATE "UserSession" s
                   SET "isRevoked" = true,
                       "revokedAt" = now(),
                       "revokedReason" = $1,
                       "version" = s."version" + 1,
                       "updatedAt" = now()
                   FROM "User" u
                   WHERE u."_id" = s."userId"
                     AND u."deletedAt" IS NULL
                     AND u."isMasterAdmin" = false
                     AND {LIVE_SESSION_WITHOUT_SSO}
                   RETURNING s."_id", s."createdAt"
               )
               SELECT "_id"::text FROM ended ORDER BY "createdAt" DESC, "_id" ASC"#
        )))
        .bind(SIGNED_IN_WITHOUT_SSO_REASON)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let count = u32::try_from(ended.len()).unwrap_or(u32::MAX);
        self.announce_sessions_ended(ended).await;
        Ok(count)
    }

    async fn end_user_sessions_without_sso(&self, user_id: &str) -> Result<u32, DomainError> {
        let Some(id) = id_of(user_id) else {
            return Ok(0);
        };
        let ended = end_sessions_without_sso_of(&self.pool, id).await?;
        let count = u32::try_from(ended.len()).unwrap_or(u32::MAX);
        self.announce_sessions_ended(ended).await;
        Ok(count)
    }

    async fn count_people_with_saved_sign_in_settings(&self) -> Result<usize, DomainError> {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*)::bigint FROM "User" u WHERE {COVERED_PEOPLE_WITH_SETTINGS_SQL}"#
        )))
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    async fn list_user_ids_with_saved_sign_in_settings(&self) -> Result<Vec<String>, DomainError> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT u."_id"::text FROM "User" u
               WHERE {COVERED_PEOPLE_WITH_SETTINGS_SQL}
               ORDER BY u."_id"::text ASC"#
        )))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)
    }

    async fn rehash_password(
        &self,
        user_id: &str,
        rehash: PasswordRehash<'_>,
    ) -> Result<(), DomainError> {
        sqlx::query(
            r#"UPDATE "User" SET "password" = $1, "passwordSalt" = $2,
               "isPasswordGenerated" = false
               WHERE "_id" = $3::uuid AND "password" IS NOT DISTINCT FROM $4
               AND "passwordSalt" IS NOT DISTINCT FROM $5"#,
        )
        .bind(rehash.hash)
        .bind(rehash.salt)
        .bind(user_id)
        .bind(rehash.read_hash)
        .bind(rehash.read_salt)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn mark_password_presented(&self, user_id: &str) {
        if let Some(rehash) = &self.rehash_on_use {
            rehash.mark_presented("User", "password", user_id).await;
        }
    }

    async fn get_api_key(&self, id: &str) -> Result<Option<ApiKeyRecord>, DomainError> {
        let Some(id) = id_of(id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "apiKey", "apiKeyHint", "expiresAt" FROM "ApiKey"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.as_ref().map(api_key_from).transpose().map_err(failed)
    }

    async fn upsert_api_key(&self, key: ApiKeyRecord) -> Result<(), DomainError> {
        let (Some(id), Some(project)) = (id_of(&key.id), id_of(&key.project_id)) else {
            return Err(DomainError::BadData(
                "An API key's and its project's IDs must be UUIDs.".to_string(),
            ));
        };
        let expires = key
            .expires_at_ms
            .unwrap_or(API_KEY_WITHOUT_END_MS)
            .min(API_KEY_WITHOUT_END_MS);
        sqlx::query(
            r#"INSERT INTO "ApiKey" AS k ("_id", "projectId", "name", "slug", "apiKey",
               "apiKeyHint", "expiresAt", "isEnabled", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, true, 1, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "projectId" = EXCLUDED."projectId",
               "name" = EXCLUDED."name", "apiKey" = EXCLUDED."apiKey", "apiKeyHint" = EXCLUDED."apiKeyHint",
               "expiresAt" = EXCLUDED."expiresAt", "version" = k."version" + 1,
               "updatedAt" = now()"#,
        )
        .bind(id)
        .bind(project)
        .bind(&key.name)
        .bind(Slug::get_slug(nonempty(&key.name).unwrap_or("api-key"), Some(100)))
        .bind(&key.key_hash)
        .bind(nonempty(&key.api_key_hint))
        .bind(at(expires))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn api_key_allow_rows(
        &self,
        api_key_id: &str,
        project_id: &str,
    ) -> Result<Vec<(String, Vec<String>)>, DomainError> {
        let (Some(api_key_id), Some(project_id)) = (id_of(api_key_id), id_of(project_id)) else {
            return Ok(Vec::new());
        };
        let rows: Vec<(String, Vec<String>)> = sqlx::query_as(
            r#"SELECT p."permission",
                ARRAY(
                    SELECT lower(pl."labelId"::text) FROM "ApiKeyPermissionLabel" pl
                    JOIN "Label" l ON l."_id" = pl."labelId" AND l."deletedAt" IS NULL
                    WHERE pl."apiKeyPermissionId" = p."_id" ORDER BY pl."labelId"
                ) AS "labelIds"
            FROM "ApiKeyPermission" p
            WHERE p."apiKeyId" = $1 AND p."projectId" = $2 AND p."deletedAt" IS NULL
              AND p."isBlockPermission" IS NOT TRUE"#,
        )
        .bind(api_key_id)
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(rows)
    }

    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRecord>, DomainError> {
        let normalized = email.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Ok(None);
        }
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{SELECT_USERS} AND LOWER(u."email") = $1 ORDER BY u."createdAt", u."_id" LIMIT 1"#
        )))
        .bind(normalized)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(self.users_from(rows).await?.pop())
    }

    async fn revoke_all_user_sessions(
        &self,
        user_id: &str,
        reason: &str,
    ) -> Result<u32, DomainError> {
        let Some(user) = id_of(user_id) else {
            return Ok(0);
        };
        let ended = end_all_sessions(&self.pool, user, reason).await?;
        let count = u32::try_from(ended.len()).unwrap_or(u32::MAX);
        self.announce_sessions_ended(ended).await;
        Ok(count)
    }

    async fn save_registration_token(
        &self,
        user_id: &str,
        email: &str,
        token: &str,
        expires_at_ms: i64,
    ) -> Result<(), DomainError> {
        let (Some(uid), Some(tok_uuid)) = (id_of(user_id), id_of(token)) else {
            return Err(DomainError::BadData(
                "Registration token userId and token must be UUIDs.".to_string(),
            ));
        };
        let expires = at(expires_at_ms).unwrap_or_else(Utc::now);
        sqlx::query(
            r#"INSERT INTO "EmailVerificationToken"
               ("_id", "userId", "email", "token", "expires", "version",
                "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, 1, $6, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(uid)
        .bind(email.trim().to_ascii_lowercase())
        .bind(tok_uuid)
        .bind(expires)
        .bind(SYSTEM_ACTOR)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn reduce_routine_emails_for_project(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, DomainError> {
        let (Some(pid), Some(uid)) = (id_of(project_id), id_of(user_id)) else {
            return Err(DomainError::BadData(
                "Project ID and User ID must be UUIDs.".to_string(),
            ));
        };
        let lock_key = format!("routine-email-settings:{pid}:{uid}");
        let events: Vec<&str> = ROUTINE_EMAIL_EVENT_TYPES.to_vec();
        let mut tx = self.pool.begin().await.map_err(failed)?;
        sqlx::query(r#"SELECT pg_advisory_xact_lock(hashtextextended($1, 0))"#)
            .bind(&lock_key)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        sqlx::query(
            r#"UPDATE "UserNotificationSetting"
               SET "alertByEmail" = false, "updatedAt" = now(), "version" = "version" + 1
               WHERE "userId" = $1 AND "projectId" = $2
                 AND "eventType" = ANY($3::text[])
                 AND "deletedAt" IS NULL AND "alertByEmail" = true"#,
        )
        .bind(uid)
        .bind(pid)
        .bind(&events)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting"
                 ("userId", "projectId", "eventType", "alertByEmail",
                  "createdByUserId", "createdByActorType", "version", "createdAt", "updatedAt")
               SELECT $1::uuid, $2::uuid, event."eventType", false, $1::uuid, $4, 1, now(), now()
               FROM unnest($3::text[]) AS event("eventType")
               WHERE NOT EXISTS (
                 SELECT 1 FROM "UserNotificationSetting" setting
                 WHERE setting."userId" = $1 AND setting."projectId" = $2
                   AND setting."eventType" = event."eventType"
                   AND setting."deletedAt" IS NULL
               )"#,
        )
        .bind(uid)
        .bind(pid)
        .bind(&events)
        .bind(SYSTEM_ACTOR)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        Ok(ROUTINE_EMAIL_EVENT_TYPES.len())
    }
}
