//! PostgreSQL row decoders, SSO provider loaders, and private-resource table metadata.

use super::*;
use crate::member_set_up::verified_address_on;
use ou_db_pg::check_text_length;
use ou_db_pg::page_addresses::{custom_domains_of, PageAddresses};
use ou_db_pg::project_sso_consents::end_consents_of;
use ou_db_pg::typed_values::stored_url;
use ou_db_pg::{DbError, PostgresErrorTranslator};
use serde_json::Map;
use sqlx::PgConnection;

const REFUSAL_CODE_FIELD: &str = "refusalCode";

/// The ID `text` names, if it is one: a row's `_id` is a UUID, so no row has another.
pub(super) fn id_of(text: &str) -> Option<Uuid> {
    Uuid::parse_str(text.trim()).ok()
}

/// Whether the server has no account to sign in to yet, and no project
/// either: one whose accounts were emptied out from under its projects is not
/// a new one.
pub(super) const IS_AWAITING_FIRST_ACCOUNT_SQL: &str = r#"
    SELECT NOT EXISTS (SELECT 1 FROM "User" WHERE "deletedAt" IS NULL)
       AND NOT EXISTS (SELECT 1 FROM "Project" WHERE "deletedAt" IS NULL)"#;

/// Refuses a name longer than an account takes, such as one an identity provider gives.
pub(super) fn check_name(name: &str) -> Result<(), AuthError> {
    check_text_length("User", "name", name)
        .map_err(|refusal| AuthError::BadData(refusal.to_string()))
}

/// Writes what `changed` changes of the account `read` in `conn`'s transaction, and nothing else;
/// with an address that is verified now, what its owner starts with in each project they are in.
/// With two-factor authentication turned on, the consents given without it end.
pub(super) async fn write_account(
    conn: &mut PgConnection,
    read: &UserRecord,
    changed: &UserRecord,
) -> Result<(), AuthError> {
    let Some(id) = id_of(&read.id) else {
        return Ok(());
    };
    if read.name != changed.name {
        check_name(&changed.name)?;
    }
    let mut update = QueryBuilder::<Postgres>::new(
        r#"UPDATE "User" SET "version" = "version" + 1, "updatedAt" = now()"#,
    );
    macro_rules! write_changed {
        ($($column:literal: $field:ident $(as $read_as:expr)?),+ $(,)?) => {$(
            if read.$field != changed.$field {
                let value = changed.$field.clone();
                $(let value = $read_as(value);)?
                update.push(concat!(", \"", $column, "\" = ")).push_bind(value);
            }
        )+};
    }
    let nonempty = |text: String| Some(text).filter(|text| !text.is_empty());
    let file = |id: Option<String>| id.as_deref().and_then(id_of);
    write_changed!(
        "email": email,
        "name": name as nonempty,
        "timezone": timezone,
        "clockFormat": clock_format,
        "language": language,
        "profilePictureId": profile_pic_id as file,
        "password": password_hash as nonempty,
        "passwordSalt": password_salt,
        "isPasswordGenerated": is_password_generated,
        "isEmailVerified": is_email_verified,
        "isBlocked": is_blocked,
        "isMasterAdmin": is_master_admin,
        "enableTwoFactorAuth": enable_two_factor_auth,
        "resetPasswordToken": reset_password_token,
        "resetPasswordExpires": reset_password_expires_at,
        "magicLinkToken": magic_link_token,
        "magicLinkExpires": magic_link_expires_at,
    );
    // A change of the address asked for before the new password is confirmed no more.
    if read.password_hash != changed.password_hash {
        update.push(
            r#", "newUnverifiedTemporaryEmail" = NULL, "newUnverifiedTemporaryEmailExpires" = NULL"#,
        );
    }
    if changed.is_email_verified && !read.is_email_verified {
        update.push(r#", "isEmailUnproved" = NULL"#);
    }
    update
        .push(r#" WHERE "_id" = "#)
        .push_bind(id)
        .push(r#" AND "deletedAt" IS NULL"#);
    update.build().execute(&mut *conn).await.map_err(failed)?;
    if changed.enable_two_factor_auth && !read.enable_two_factor_auth {
        end_consents_of(&mut *conn, &[id]).await.map_err(failed)?;
    }
    if changed.is_email_verified && !(read.is_email_verified && read.email == changed.email) {
        verified_address_on(conn, id).await.map_err(failed)?;
    }
    Ok(())
}

/// Notes that the address of the account `user` is proved, and says whether nobody had proved it
/// until now ([`IdentityStore::is_address_unproved`]). An account with two-factor authentication
/// is left as it is, unless `also_with_two_factor`.
pub(super) async fn note_proved(
    executor: impl PgExecutor<'_>,
    user: Uuid,
    also_with_two_factor: bool,
) -> Result<bool, AuthError> {
    let done = sqlx::query(
        r#"UPDATE "User" SET "isEmailUnproved" = NULL
           WHERE "_id" = $1 AND "isEmailUnproved" AND "deletedAt" IS NULL
             AND ($2 OR "enableTwoFactorAuth" IS NOT TRUE)"#,
    )
    .bind(user)
    .bind(also_with_two_factor)
    .execute(executor)
    .await
    .map_err(failed)?;
    Ok(done.rows_affected() > 0)
}

/// Removes what else than its password and its sessions opens the account `user`: passkeys and
/// security keys, authenticator apps other than `own_app`, backup codes, and the MCP clients
/// connected to it.
pub(super) async fn remove_other_ways_in(
    conn: &mut PgConnection,
    user: Uuid,
    own_app: Option<Uuid>,
) -> Result<(), AuthError> {
    let other_apps = sqlx::query(
        r#"DELETE FROM "UserTotpAuth" WHERE "userId" = $1 AND "_id" IS DISTINCT FROM $2"#,
    );
    let removed = other_apps.bind(user).bind(own_app).execute(&mut *conn);
    removed.await.map_err(failed)?;
    for statement in [
        r#"DELETE FROM "UserWebAuthn" WHERE "userId" = $1"#,
        r#"DELETE FROM "UserTwoFactorBackupCode" WHERE "userId" = $1"#,
        r#"DELETE FROM "McpOAuthGrant" WHERE "userId" = $1"#,
    ] {
        let removed = sqlx::query(statement).bind(user).execute(&mut *conn).await;
        removed.map_err(failed)?;
    }
    Ok(())
}

/// Saves `user` as a new account, with the visitor attribution its sign-up
/// carried.
pub(super) async fn insert_account(
    executor: impl PgExecutor<'_>,
    mut user: UserRecord,
    attribution: Option<&SignUpAttribution>,
) -> Result<UserRecord, AuthError> {
    let none = SignUpAttribution::default();
    let attr = attribution.unwrap_or(&none);
    user.email = user.email.trim().to_ascii_lowercase();
    let id = id_of(&user.id)
        .ok_or_else(|| AuthError::BadData("An account's ID must be a UUID.".to_string()))?;
    check_name(&user.name)?;
    let slug = Slug::get_slug(nonempty(&user.name).unwrap_or("user"), Some(100));
    let profile_picture = user.profile_pic_id.as_deref().and_then(id_of);
    let click_ids = attr.click_ids.clone().map(Value::Object);
    let first_touch = attr.first_touch.clone().map(Value::Object);
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "timezone", "profilePictureId",
           "password", "passwordSalt", "isPasswordGenerated", "isEmailVerified", "isBlocked",
           "isMasterAdmin", "enableTwoFactorAuth", "resetPasswordToken",
           "resetPasswordExpires", "magicLinkToken", "magicLinkExpires", "version",
           "createdByActorType", "clockFormat", "language",
           "utmSource", "utmMedium", "utmCampaign", "utmTerm", "utmContent", "utmUrl",
           "utmId", "utmSourcePlatform", "utmCreativeFormat", "utmMarketingTactic",
           "gadSource", "gadCampaignId", "clickIds", "firstTouchAttribution",
           "isEmailUnproved", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
           $17, 1, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30, $31,
           $32, $33, $34, $35, now(), now())"#,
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
    .bind(&attr.utm.utm_source)
    .bind(&attr.utm.utm_medium)
    .bind(&attr.utm.utm_campaign)
    .bind(&attr.utm.utm_term)
    .bind(&attr.utm.utm_content)
    .bind(&attr.utm.utm_url)
    .bind(&attr.utm.utm_id)
    .bind(&attr.utm.utm_source_platform)
    .bind(&attr.utm.utm_creative_format)
    .bind(&attr.utm.utm_marketing_tactic)
    .bind(&attr.utm.gad_source)
    .bind(&attr.utm.gad_campaign_id)
    .bind(click_ids)
    .bind(first_touch)
    .bind(user.starts_with_unproved_address().then_some(true))
    .execute(executor)
    .await
    .map_err(failed)?;
    Ok(user)
}

/// A stored SAML signing key that does not read, or whose certificate is not of it.
pub(super) fn unusable_saml_signing_key() -> AuthError {
    tracing::error!("{UNUSABLE_SAML_SIGNING_KEY_MESSAGE}");
    AuthError::ServiceUnavailable(UNUSABLE_SAML_SIGNING_KEY_MESSAGE.to_string())
}

/// The column a write left empty that the table requires (`not_null_violation`).
fn required_column(err: &sqlx::Error) -> Option<String> {
    let err = err.as_database_error()?;
    if err.code().as_deref() != Some("23502") {
        return None;
    }
    err.try_downcast_ref::<sqlx::postgres::PgDatabaseError>()?
        .column()
        .map(str::to_string)
}

/// Maps a translated [`DbError`] from [`PostgresErrorTranslator`] into an [`AuthError`],
/// returning `None` when the error remained an untranslated database failure.
fn translated_db_error(err: DbError) -> Option<AuthError> {
    match err {
        DbError::BadData(msg) => Some(AuthError::BadData(msg)),
        DbError::NameTaken { message, .. } => Some(AuthError::Refused {
            message,
            details: Map::from_iter([(REFUSAL_CODE_FIELD.to_string(), Value::from("name_taken"))]),
        }),
        DbError::ValueTaken { message, field, .. } => {
            let mut details =
                Map::from_iter([(REFUSAL_CODE_FIELD.to_string(), Value::from("value_taken"))]);
            if let Some(field) = field {
                details.insert("field".to_string(), Value::from(field));
            }
            Some(AuthError::Refused { message, details })
        }
        DbError::QueryTimeout(msg) => Some(AuthError::QueryTimeout(msg)),
        _ => None,
    }
}

pub(super) fn failed(err: sqlx::Error) -> AuthError {
    if let Some(column) = required_column(&err) {
        return AuthError::BadData(format!(
            "{column} is required. Fill in {column}, then try again."
        ));
    }
    if let Some(mapped) = translated_db_error(PostgresErrorTranslator::translate_sqlx(&err, None)) {
        return mapped;
    }
    tracing::warn!(error = %err, "The identity store could not read or write its database.");
    AuthError::ServiceUnavailable(IDENTITY_STORE_UNAVAILABLE_MESSAGE.to_string())
}

pub(super) fn flag(row: &PgRow, column: &str) -> Result<bool, sqlx::Error> {
    Ok(row.try_get::<Option<bool>, _>(column)?.unwrap_or(false))
}

pub(super) fn text(row: &PgRow, column: &str) -> Result<String, sqlx::Error> {
    Ok(row
        .try_get::<Option<String>, _>(column)?
        .unwrap_or_default())
}

pub(super) fn uuid_text(row: &PgRow, column: &str) -> Result<Option<String>, sqlx::Error> {
    Ok(row
        .try_get::<Option<Uuid>, _>(column)?
        .map(|id| id.to_string()))
}

pub(super) fn nonempty(value: &str) -> Option<&str> {
    (!value.is_empty()).then_some(value)
}

pub(super) fn user_of(row: &PgRow) -> Result<UserRecord, sqlx::Error> {
    Ok(UserRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        email: text(row, "email")?,
        name: text(row, "name")?,
        timezone: row.try_get("timezone")?,
        clock_format: row.try_get("clockFormat")?,
        language: row.try_get("language")?,
        profile_pic_id: uuid_text(row, "profilePictureId")?,
        password_hash: text(row, "password")?,
        password_salt: row.try_get("passwordSalt")?,
        is_password_generated: flag(row, "isPasswordGenerated")?,
        is_email_verified: flag(row, "isEmailVerified")?,
        is_blocked: flag(row, "isBlocked")?,
        is_master_admin: flag(row, "isMasterAdmin")?,
        enable_two_factor_auth: flag(row, "enableTwoFactorAuth")?,
        reset_password_token: row.try_get("resetPasswordToken")?,
        reset_password_expires_at: row.try_get("resetPasswordExpires")?,
        magic_link_token: row.try_get("magicLinkToken")?,
        magic_link_expires_at: row.try_get("magicLinkExpires")?,
    })
}

impl PgIdentityStore {
    pub(super) fn session_of(
        &self,
        row: &PgRow,
        refresh_token: String,
    ) -> Result<UserSessionRecord, sqlx::Error> {
        let created_at: DateTime<Utc> = row.try_get("createdAt")?;
        let info: Option<Value> = row.try_get("additionalInfo")?;
        let sign_out: Option<Value> = row.try_get("identityProviderSignOut")?;
        let is_global_login =
            info.as_ref().and_then(|i| i.get("isGlobalLogin")) != Some(&Value::Bool(false));
        let reauthenticated_at = read_sign_in_again_reauthenticated_at(info.as_ref());
        Ok(UserSessionRecord {
            id: row.try_get::<Uuid, _>("_id")?.to_string(),
            user_id: row.try_get::<Uuid, _>("userId")?.to_string(),
            refresh_token,
            refresh_token_expires_at: row.try_get("refreshTokenExpiresAt")?,
            // `UserSessionService.isSsoSignIn`: only `false` is single sign-on.
            is_global_login,
            is_revoked: row.try_get("isRevoked")?,
            user_agent: row.try_get("userAgent")?,
            ip_address: row.try_get("ipAddress")?,
            device_name: row.try_get("deviceName")?,
            device_type: row.try_get("deviceType")?,
            device_os: row.try_get("deviceOS")?,
            device_browser: row.try_get("deviceBrowser")?,
            created_at,
            last_active_at: row
                .try_get::<Option<DateTime<Utc>>, _>("lastActiveAt")?
                .unwrap_or(created_at),
            reauthenticated_at,
            additional_info: info,
            saml_sign_in: sign_out
                .as_ref()
                .and_then(|record| self.saml_sign_in_of(record)),
            oidc_sign_in: sign_out.and_then(|record| self.oidc_sign_in_of(&record)),
        })
    }

    /// A session's OpenID Connect sign-in, from its `identityProviderSignOut`
    /// (`OidcIdentityProviderSignOutRecord`, its ID token encrypted), when it is one OneUptime
    /// may use (`readIdentityProviderSignOutRecord`).
    pub(super) fn oidc_sign_in_of(&self, record: &Value) -> Option<OidcSessionSignIn> {
        let text = |field: &str| record.get(field).and_then(Value::as_str);
        let id_token = self.decrypt(text("idToken")?.to_string());
        OidcSessionSignIn::read(
            text("providerType")?,
            text("providerId")?,
            text("endSessionEndpoint")?,
            &id_token,
        )
    }

    /// A session's SAML sign-in, from its `identityProviderSignOut`
    /// (`SamlIdentityProviderSignOutRecord`, its Name ID and session index
    /// encrypted, the Name ID's format and qualifiers as they are).
    pub(super) fn saml_sign_in_of(&self, record: &Value) -> Option<SamlSessionSignIn> {
        let provider_type = record.get("providerType")?.as_str()?;
        if provider_type != "ProjectSSO" && provider_type != "GlobalSSO" {
            return None;
        }
        let text = |field: &str| {
            record
                .get(field)
                .and_then(Value::as_str)
                .map(ToString::to_string)
        };
        SamlSessionSignIn::read(
            provider_type,
            &text("providerId")?,
            SamlNameId {
                value: self.decrypt(text("nameId")?),
                format: text("nameIdFormat"),
                name_qualifier: text("nameIdNameQualifier"),
                sp_name_qualifier: text("nameIdSpNameQualifier"),
            },
            text("sessionIndex").map(|index| self.decrypt(index)),
        )
    }

    pub(super) async fn find_user_where(
        &self,
        condition: &str,
        value: &str,
    ) -> Result<Option<UserRecord>, AuthError> {
        let sql = format!(
            r#"SELECT {USER_COLUMNS} FROM "User" WHERE {condition} AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(value)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.as_ref().map(user_of).transpose().map_err(failed)
    }

    /// Signs out of the live sessions `condition` names ([`end_sessions`]), as asked from the
    /// address `signed_out_from`, and says so to every server.
    pub(super) async fn sign_out_of(
        &self,
        condition: &str,
        binds: &[Uuid],
        signed_out_from: Option<&str>,
    ) -> Result<usize, AuthError> {
        let ended = end_sessions(&self.pool, condition, binds, SIGNED_OUT).await?;
        let count = ended.len();
        self.end_sessions_everywhere(ended, signed_out_from).await;
        Ok(count)
    }
}

/// The password that the row `id` of `table` holds, an account or a private page's reader, read
/// with `lock`, if any.
pub(super) async fn stored_password(
    executor: impl PgExecutor<'_>,
    table: &str,
    id: Uuid,
    lock: &str,
) -> Result<Option<StoredPassword>, AuthError> {
    let sql =
        format!(r#"SELECT "password", "passwordSalt" FROM "{table}" WHERE "_id" = $1 {lock}"#);
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(id);
    let row = row.fetch_optional(executor).await.map_err(failed)?;
    let read = |row: PgRow| {
        Ok(StoredPassword {
            hash: text(&row, "password")?,
            salt: row.try_get("passwordSalt")?,
        })
    };
    row.map(read).transpose().map_err(failed)
}

/// Refuses a sign-in that read another password than the row `id` of `table` has by now, and
/// keeps the one it has until `write` ends. Whoever sets a new one writes it first and then ends
/// the sessions there are: so either it is here already, or it waits for `write` and ends the
/// session that `write` makes with the others.
pub(super) async fn assert_password_still(
    write: &mut PgConnection,
    table: &str,
    id: Uuid,
    read: &StoredPassword,
) -> Result<(), AuthError> {
    let held = stored_password(write, table, id, "FOR SHARE").await?;
    if held.as_ref() == Some(read) {
        return Ok(());
    }
    Err(password_changed_meanwhile())
}

/// Ends the live sessions `condition` names, kept with `reason` as Node's `revokeSessionById`
/// keeps them (`SESSION_END_CAUSE_REVOKED_REASONS`), and gives them in the order `updateBy`
/// hands them to `onUpdateSuccess`: newest first.
pub(super) async fn end_sessions(
    executor: impl PgExecutor<'_>,
    condition: &str,
    binds: &[Uuid],
    reason: &str,
) -> Result<Vec<Uuid>, AuthError> {
    let sql = format!(
        r#"WITH ended AS (
             UPDATE "UserSession" SET "isRevoked" = true, "revokedAt" = now(),
             "revokedReason" = ${}, "updatedAt" = now(), "version" = "version" + 1
             WHERE {condition} AND "isRevoked" = false AND "deletedAt" IS NULL
             RETURNING "_id", "createdAt")
           SELECT "_id" FROM ended ORDER BY "createdAt" DESC, "_id" ASC"#,
        binds.len() + 1
    );
    let mut query = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()));
    for bind in binds {
        query = query.bind(*bind);
    }
    query.bind(reason).fetch_all(executor).await.map_err(failed)
}

/// Deletes the emailed link's `token`, and says whether it was still there.
pub(super) async fn delete_email_token(
    executor: impl PgExecutor<'_>,
    token: &str,
) -> Result<bool, AuthError> {
    let Some(token) = id_of(token) else {
        return Ok(false);
    };
    let done = sqlx::query(r#"DELETE FROM "EmailVerificationToken" WHERE "token" = $1"#)
        .bind(token)
        .execute(executor)
        .await
        .map_err(failed)?;
    Ok(done.rows_affected() > 0)
}

pub(super) fn webauthn_of(row: &PgRow) -> Result<StoredWebAuthnCredential, sqlx::Error> {
    let public_key: String = row.try_get("publicKey")?;
    let transports = text(row, "transports")?;
    Ok(StoredWebAuthnCredential {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        user_id: uuid_text(row, "userId")?.unwrap_or_default(),
        credential_id: row.try_get("credentialId")?,
        // Node keeps the COSE key in standard base64 (`Buffer.toString("base64")`).
        public_key_cose_b64: STANDARD
            .decode(public_key.as_bytes())
            .map_or(public_key, |key| URL_SAFE_NO_PAD.encode(key)),
        counter: text(row, "counter")?.trim().parse().unwrap_or(0),
        is_passkey: row.try_get("isPasskey")?,
        name: row.try_get("name")?,
        transports: serde_json::from_str(&transports).unwrap_or_default(),
    })
}

pub(super) fn totp_of(row: &PgRow) -> Result<TotpAuthenticatorRecord, sqlx::Error> {
    Ok(TotpAuthenticatorRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        user_id: uuid_text(row, "userId")?.unwrap_or_default(),
        name: row.try_get("name")?,
        secret: row.try_get("twoFactorSecret")?,
        otp_url: row.try_get("twoFactorOtpUrl")?,
        is_verified: row.try_get("isVerified")?,
    })
}

pub(super) fn invitation_of(row: &PgRow) -> Result<InvitationRecord, sqlx::Error> {
    Ok(InvitationRecord {
        token: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        team_id: uuid_text(row, "teamId")?.unwrap_or_default(),
        email: text(row, "email")?,
        accepted: row.try_get("hasAcceptedInvitation")?,
    })
}

// ============================================================================
// Single sign-on providers
// ============================================================================

/// What a provider is read for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProviderUse {
    /// To sign people in, which the providers of a project that is blocked or gone do not do.
    SignIn,
    /// To sign people out of it again, which a blocked project's go on doing.
    SignOut,
}

/// One of the tables a kind of provider is kept in.
pub(super) struct ProviderTable {
    pub(super) table: &'static str,
    /// The column naming whose provider it is; none for a server-wide one.
    pub(super) owner: Option<&'static str>,
    /// The project provider's teams (`ProjectSsoTeam`): table and its column.
    pub(super) teams: Option<(&'static str, &'static str)>,
    /// A server-wide provider's projects and their teams: the attachment
    /// table, its provider column, the teams table and its attachment column.
    pub(super) attachments: Option<(&'static str, &'static str, &'static str, &'static str)>,
    /// Whether its rows say how to sign out of the provider.
    pub(super) has_sign_out: bool,
}

pub(super) const SAML_TABLES: [ProviderTable; 5] = [
    ProviderTable {
        table: "ProjectSSO",
        owner: Some("projectId"),
        teams: Some(("ProjectSsoTeam", "projectSsoId")),
        attachments: None,
        has_sign_out: true,
    },
    ProviderTable {
        table: "GlobalSSO",
        owner: None,
        teams: None,
        attachments: Some((
            "GlobalSSOProject",
            "globalSsoId",
            "GlobalSSOProjectTeam",
            "globalSsoProjectId",
        )),
        has_sign_out: true,
    },
    ProviderTable {
        table: "StatusPageSSO",
        owner: Some("statusPageId"),
        teams: None,
        attachments: None,
        has_sign_out: false,
    },
    ProviderTable {
        table: "DashboardSSO",
        owner: Some("dashboardId"),
        teams: None,
        attachments: None,
        has_sign_out: false,
    },
    ProviderTable {
        table: "FormSSO",
        owner: Some("formId"),
        teams: None,
        attachments: None,
        has_sign_out: false,
    },
];

pub(super) const OIDC_TABLES: [ProviderTable; 5] = [
    ProviderTable {
        table: "ProjectOIDC",
        owner: Some("projectId"),
        teams: Some(("ProjectOidcTeam", "projectOidcId")),
        attachments: None,
        has_sign_out: true,
    },
    ProviderTable {
        table: "GlobalOIDC",
        owner: None,
        teams: None,
        attachments: Some((
            "GlobalOIDCProject",
            "globalOidcId",
            "GlobalOIDCProjectTeam",
            "globalOidcProjectId",
        )),
        has_sign_out: true,
    },
    ProviderTable {
        table: "StatusPageOIDC",
        owner: Some("statusPageId"),
        teams: None,
        attachments: None,
        has_sign_out: false,
    },
    ProviderTable {
        table: "DashboardOIDC",
        owner: Some("dashboardId"),
        teams: None,
        attachments: None,
        has_sign_out: false,
    },
    ProviderTable {
        table: "FormOIDC",
        owner: Some("formId"),
        teams: None,
        attachments: None,
        has_sign_out: false,
    },
];

impl ProviderTable {
    pub(super) fn select(&self, columns: &str, provider_use: ProviderUse) -> String {
        let owner = self.owner.map_or_else(
            || "NULL::uuid".to_string(),
            |column| format!(r#""{column}""#),
        );
        let sign_out = if self.has_sign_out {
            r#""signOutOfIdentityProvider""#
        } else {
            "false"
        };
        let sign_up = if self.attachments.is_some() {
            r#""disableSignUpWithSso""#
        } else {
            "false"
        };
        let of_an_open_project = match (self.owner, provider_use) {
            (Some("projectId"), ProviderUse::SignIn) => {
                r#" AND "projectId" IN (SELECT "_id" FROM "Project"
                    WHERE "deletedAt" IS NULL AND "isBlocked" = false)"#
            }
            _ => "",
        };
        format!(
            r#"SELECT {columns}, {owner} AS "ownerId", {sign_out} AS "signsOut",
               {sign_up} AS "noSignUp" FROM "{}" WHERE "deletedAt" IS NULL{of_an_open_project}"#,
            self.table
        )
    }
}

pub(super) const SAML_COLUMNS: &str = r#""_id", "name", "description", "isEnabled", "signOnURL",
    "issuerURL", "publicCertificate", "signatureMethod", "digestMethod""#;

pub(super) const OIDC_COLUMNS: &str = r#""_id", "name", "description", "isEnabled", "discoveryURL",
    "issuerURL", "clientId", "clientSecret", "scopes", "emailClaimName""#;

impl PgIdentityStore {
    /// When a status page reader's session ends by its page's "Sign readers out after" (Node's
    /// `getPrivateUserSessionEndsAt`): its sign-in plus that many hours, or `None` for another
    /// kind of page, a page with no limit, or a value outside what can be written.
    pub(super) async fn private_session_ends_at(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        signed_in_at: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, AuthError> {
        let (PrivateResourceKind::StatusPage, Some(page)) = (kind, id_of(resource_id)) else {
            return Ok(None);
        };
        let hours: Option<i64> = sqlx::query_scalar(
            r#"SELECT "privateUserSessionLengthInHours"::bigint FROM "StatusPage" WHERE "_id" = $1"#,
        )
        .bind(page)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?
        .flatten();
        Ok(hours
            .filter(|hours| (1..=MAX_PRIVATE_USER_SESSION_LENGTH_IN_HOURS).contains(hours))
            .map(|hours| signed_in_at + ChronoDuration::hours(hours)))
    }

    /// The installation's stored SAML signing key, or `None` when no row is stored; a row that
    /// does not read, or whose certificate is not of its key, is refused rather than signed with
    /// (Node's `InstanceSamlSigningKeyService.readStoredKeyPair`).
    pub(super) async fn read_instance_saml_signing_key(
        &self,
    ) -> Result<Option<SamlSigningKey>, AuthError> {
        let row: Option<(String, String)> = sqlx::query_as(
            r#"SELECT "privateKey", "certificate" FROM "InstanceSamlSigningKey" WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some((stored, certificate)) = row else {
            return Ok(None);
        };
        let private_key = ou_crypto::read_stored_value(
            &stored,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
        .ok_or_else(unusable_saml_signing_key)?;
        let key = SamlSigningKey::from_pem(&private_key, &certificate)
            .map_err(|_| unusable_saml_signing_key())?;
        if !key.is_certificate_of_key() {
            return Err(unusable_saml_signing_key());
        }
        Ok(Some(key))
    }

    pub(super) async fn provider_rows(
        &self,
        (table, provider_use): (&ProviderTable, ProviderUse),
        columns: &str,
        condition: &str,
        bind: Option<Uuid>,
    ) -> Result<Vec<PgRow>, AuthError> {
        let sql = format!(
            r#"{} AND {condition} ORDER BY "createdAt""#,
            table.select(columns, provider_use)
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        if let Some(bind) = bind {
            query = query.bind(bind);
        }
        query.fetch_all(&self.pool).await.map_err(failed)
    }

    /// The provider's teams (`ProjectSsoTeam`), or a server-wide one's projects.
    pub(super) async fn provider_teams(
        &self,
        table: &ProviderTable,
        provider_id: Uuid,
    ) -> Result<(Vec<String>, Vec<GlobalSsoAttachment>), AuthError> {
        let mut teams = Vec::new();
        if let Some((join, column)) = table.teams {
            let sql = format!(r#"SELECT "teamId" FROM "{join}" WHERE "{column}" = $1"#);
            for row in sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(provider_id)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?
            {
                teams.push(
                    row.try_get::<Uuid, _>("teamId")
                        .map_err(failed)?
                        .to_string(),
                );
            }
        }
        let mut attachments = Vec::new();
        if let Some((projects, column, project_teams, project_column)) = table.attachments {
            let sql = format!(
                r#"SELECT "_id", "projectId", "isEnabled" FROM "{projects}"
                   WHERE "{column}" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#
            );
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(provider_id)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
            for row in rows {
                let attachment_id: Uuid = row.try_get("_id").map_err(failed)?;
                let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
                // Only the project's own teams (`GlobalSsoProvisioning`).
                let sql = format!(
                    r#"SELECT j."teamId" FROM "{project_teams}" j
                       JOIN "Team" t ON t."_id" = j."teamId" AND t."projectId" = $2
                       AND t."deletedAt" IS NULL WHERE j."{project_column}" = $1"#
                );
                let mut valid_team_ids = Vec::new();
                for team in sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(attachment_id)
                    .bind(project_id)
                    .fetch_all(&self.pool)
                    .await
                    .map_err(failed)?
                {
                    valid_team_ids.push(
                        team.try_get::<Uuid, _>("teamId")
                            .map_err(failed)?
                            .to_string(),
                    );
                }
                attachments.push(GlobalSsoAttachment {
                    project_id: project_id.to_string(),
                    is_enabled: row.try_get("isEnabled").map_err(failed)?,
                    valid_team_ids,
                });
            }
        }
        Ok((teams, attachments))
    }

    pub(super) async fn saml_of(
        &self,
        table: &ProviderTable,
        row: &PgRow,
    ) -> Result<SamlProviderConfig, AuthError> {
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let (default_team_ids, global_attachments) = self.provider_teams(table, id).await?;
        let sign_out_url = if table.has_sign_out {
            let sql = format!(
                r#"SELECT "singleLogoutURL" FROM "{}" WHERE "_id" = $1"#,
                table.table
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id)
                .fetch_one(&self.pool)
                .await
                .and_then(|r| r.try_get::<Option<String>, _>("singleLogoutURL"))
                .map_err(failed)?
                .map(|url| stored_url(&url))
        } else {
            None
        };
        let read = || -> Result<SamlProviderConfig, sqlx::Error> {
            Ok(SamlProviderConfig {
                id: id.to_string(),
                owner_id: uuid_text(row, "ownerId")?,
                name: row.try_get("name")?,
                description: row.try_get("description")?,
                is_enabled: row.try_get("isEnabled")?,
                sign_on_url: stored_url(row.try_get("signOnURL")?),
                sign_out_url,
                sign_out_of_identity_provider: row.try_get("signsOut")?,
                issuer_url: row.try_get("issuerURL")?,
                public_certificate_pem: row.try_get("publicCertificate")?,
                signature_method: row.try_get("signatureMethod")?,
                digest_method: row.try_get("digestMethod")?,
                default_team_ids,
                disable_sign_up_with_sso: row.try_get("noSignUp")?,
                global_attachments,
            })
        };
        read().map_err(failed)
    }

    pub(super) async fn oidc_of(
        &self,
        table: &ProviderTable,
        row: &PgRow,
    ) -> Result<OidcProviderConfig, AuthError> {
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let (default_team_ids, global_attachments) = self.provider_teams(table, id).await?;
        let read = || -> Result<OidcProviderConfig, sqlx::Error> {
            Ok(OidcProviderConfig {
                id: id.to_string(),
                owner_id: uuid_text(row, "ownerId")?,
                name: row.try_get("name")?,
                description: row.try_get("description")?,
                is_enabled: row.try_get("isEnabled")?,
                discovery_url: stored_url(row.try_get("discoveryURL")?),
                issuer_url: row.try_get("issuerURL")?,
                // Not kept: read from the discovery document at sign-in.
                authorization_endpoint: String::new(),
                client_id: row.try_get("clientId")?,
                client_secret: self.decrypt(row.try_get("clientSecret")?),
                scopes: row.try_get("scopes")?,
                email_claim: row.try_get("emailClaimName")?,
                default_team_ids,
                disable_sign_up_with_sso: row.try_get("noSignUp")?,
                sign_out_of_identity_provider: row
                    .try_get::<Option<bool>, _>("signsOut")?
                    .unwrap_or(false),
                global_attachments,
            })
        };
        read().map_err(failed)
    }

    pub(super) async fn saml_providers(
        &self,
        tables: &[&ProviderTable],
        provider_use: ProviderUse,
        condition: &str,
        bind: Option<Uuid>,
    ) -> Result<Vec<SamlProviderConfig>, AuthError> {
        let mut found = Vec::new();
        for table in tables {
            for row in self
                .provider_rows((table, provider_use), SAML_COLUMNS, condition, bind)
                .await?
            {
                found.push(self.saml_of(table, &row).await?);
            }
        }
        Ok(found)
    }

    pub(super) async fn oidc_providers(
        &self,
        tables: &[&ProviderTable],
        provider_use: ProviderUse,
        condition: &str,
        bind: Option<Uuid>,
    ) -> Result<Vec<OidcProviderConfig>, AuthError> {
        let mut found = Vec::new();
        for table in tables {
            for row in self
                .provider_rows((table, provider_use), OIDC_COLUMNS, condition, bind)
                .await?
            {
                found.push(self.oidc_of(table, &row).await?);
            }
        }
        Ok(found)
    }

    pub(super) async fn is_pg_private_sign_in_sso_valid(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        sso_binding: Option<&PrivateSsoBinding>,
        issued_at: DateTime<Utc>,
    ) -> Result<bool, AuthError> {
        let tables = private_tables(kind);
        let Some(resource_uuid) = id_of(resource_id) else {
            return Ok(false);
        };
        match sso_binding {
            Some(binding) => {
                let Some(provider_uuid) = id_of(&binding.provider_id) else {
                    return Ok(false);
                };
                let provider_table = match binding.method {
                    PrivateSsoMethod::Saml => tables.sso_table,
                    PrivateSsoMethod::Oidc => tables.oidc_table,
                };
                let sql = format!(
                    r#"SELECT "isEnabled", "signInsEndedAt"
                       FROM "{provider_table}"
                       WHERE "_id" = $1 AND "{owner}" = $2 AND "deletedAt" IS NULL
                       LIMIT 1"#,
                    owner = tables.owner,
                );
                let row: Option<(bool, Option<DateTime<Utc>>)> =
                    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
                        .bind(provider_uuid)
                        .bind(resource_uuid)
                        .fetch_optional(&self.pool)
                        .await
                        .map_err(failed)?;
                let Some((is_enabled, sign_ins_ended_at)) = row else {
                    return Ok(false);
                };
                if !is_enabled {
                    return Ok(false);
                }
                if sign_ins_ended_at.is_some_and(|ended| ended > issued_at) {
                    return Ok(false);
                }
                Ok(true)
            }
            // One no provider signed in counts while the resource does not require single
            // sign-on, however else it signs its users in, and while it is there.
            None => {
                let details =
                    <Self as IdentityStore>::find_private_resource_details(self, kind, resource_id)
                        .await?;
                Ok(details.is_some_and(|details| details.config.allow_password_sign_in))
            }
        }
    }

    pub(super) async fn is_pg_private_session_sso_valid(
        &self,
        kind: PrivateResourceKind,
        session: &PrivateSessionRecord,
    ) -> Result<bool, AuthError> {
        self.is_pg_private_sign_in_sso_valid(
            kind,
            &session.resource_id,
            session.sso_binding.as_ref(),
            session.created_at,
        )
        .await
    }
}

pub(super) fn scoped(tables: &[ProviderTable; 5]) -> Vec<&ProviderTable> {
    tables.iter().filter(|t| t.owner.is_some()).collect()
}

pub(super) fn owned_by(owner_id: &str) -> Option<Uuid> {
    id_of(owner_id)
}

// ============================================================================
// Status pages, dashboards and forms
// ============================================================================

/// Where a kind of private resource, its users and their sessions are kept.
pub(super) struct PrivateTables {
    pub(super) resource: &'static str,
    pub(super) owner: &'static str,
    pub(super) users: &'static str,
    pub(super) sessions: &'static str,
    pub(super) session_user: &'static str,
    /// SAML provider FK column on `sessions` (`statusPageSsoId` / `dashboardSsoId` / `formSsoId`).
    pub(super) sso_col: &'static str,
    /// OIDC provider FK column on `sessions` (`statusPageOidcId` / `dashboardOidcId` / `formOidcId`).
    pub(super) oidc_col: &'static str,
    /// SAML provider table (`StatusPageSSO` / `DashboardSSO` / `FormSSO`).
    pub(super) sso_table: &'static str,
    /// OIDC provider table (`StatusPageOIDC` / `DashboardOIDC` / `FormOIDC`).
    pub(super) oidc_table: &'static str,
    /// Its users sign in with emailed links (`magicLinkToken`): status pages only.
    pub(super) has_magic_links: bool,
    /// Where a session's `additionalInfo` marks it as a sign-in's one-time
    /// login code rather than a session (`LOGIN_CODE_PURPOSE_KEY`).
    pub(super) login_code_key: &'static str,
    /// The column of the resource that says after how many hours it signs its readers out
    /// (`privateUserSessionLengthInHours`): a status page's only.
    pub(super) session_hours: Option<&'static str>,
}

pub(super) fn private_tables(kind: PrivateResourceKind) -> PrivateTables {
    match kind {
        PrivateResourceKind::StatusPage => PrivateTables {
            resource: "StatusPage",
            owner: "statusPageId",
            users: "StatusPagePrivateUser",
            sessions: "StatusPagePrivateUserSession",
            session_user: "statusPagePrivateUserId",
            sso_col: "statusPageSsoId",
            oidc_col: "statusPageOidcId",
            sso_table: "StatusPageSSO",
            oidc_table: "StatusPageOIDC",
            has_magic_links: true,
            login_code_key: "oneuptimeStatusPageSessionPurpose",
            session_hours: Some("privateUserSessionLengthInHours"),
        },
        PrivateResourceKind::Dashboard => PrivateTables {
            resource: "Dashboard",
            owner: "dashboardId",
            users: "DashboardPrivateUser",
            sessions: "DashboardPrivateUserSession",
            session_user: "dashboardPrivateUserId",
            sso_col: "dashboardSsoId",
            oidc_col: "dashboardOidcId",
            sso_table: "DashboardSSO",
            oidc_table: "DashboardOIDC",
            has_magic_links: false,
            login_code_key: "oneuptimePrivateUserSessionPurpose",
            session_hours: None,
        },
        PrivateResourceKind::Form => PrivateTables {
            resource: "Form",
            owner: "formId",
            users: "FormPrivateUser",
            sessions: "FormPrivateUserSession",
            session_user: "formPrivateUserId",
            sso_col: "formSsoId",
            oidc_col: "formOidcId",
            sso_table: "FormSSO",
            oidc_table: "FormOIDC",
            has_magic_links: false,
            login_code_key: "oneuptimePrivateUserSessionPurpose",
            session_hours: None,
        },
    }
}

pub(super) const PRIVATE_KINDS: [PrivateResourceKind; 3] = [
    PrivateResourceKind::StatusPage,
    PrivateResourceKind::Dashboard,
    PrivateResourceKind::Form,
];

impl PrivateTables {
    /// How long a session of the resource `alias` may last, as an interval: `NULL`, no limit,
    /// for one that sets none. A value outside what can be written - a whole number of hours
    /// from one to a year - is no limit either.
    pub(super) fn session_length_sql(&self, alias: &str) -> String {
        self.session_hours
            .map_or("NULL::interval".to_string(), |column| {
                format!(
                    r#"(CASE WHEN {alias}."{column}" BETWEEN 1 AND 8760
                        THEN make_interval(hours => {alias}."{column}"::integer) END)"#
                )
            })
    }

    pub(super) fn user_columns(&self) -> String {
        let magic = if self.has_magic_links {
            r#""magicLinkToken", "magicLinkExpires""#
        } else {
            r#"NULL::varchar AS "magicLinkToken", NULL::timestamptz AS "magicLinkExpires""#
        };
        format!(
            r#""_id", "{}" AS "resourceId", "projectId", "email", "password", "passwordSalt",
               "resetPasswordToken", "resetPasswordExpires", {magic}"#,
            self.owner
        )
    }
}

pub(super) fn private_user_of(
    kind: PrivateResourceKind,
    row: &PgRow,
) -> Result<PrivateUserRecord, sqlx::Error> {
    Ok(PrivateUserRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        kind,
        resource_id: row.try_get::<Uuid, _>("resourceId")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        email: text(row, "email")?,
        password_hash: text(row, "password")?,
        password_salt: row.try_get("passwordSalt")?,
        reset_password_token: row.try_get("resetPasswordToken")?,
        reset_password_expires_at: row.try_get("resetPasswordExpires")?,
        magic_link_token: row.try_get("magicLinkToken")?,
        magic_link_expires_at: row.try_get("magicLinkExpires")?,
    })
}

pub(super) fn private_session_of(
    kind: PrivateResourceKind,
    row: &PgRow,
    refresh_token: String,
) -> Result<PrivateSessionRecord, sqlx::Error> {
    let sso_id: Option<Uuid> = row.try_get("ssoId")?;
    let oidc_id: Option<Uuid> = row.try_get("oidcId")?;
    let sso_binding = if let Some(pid) = sso_id {
        Some(PrivateSsoBinding {
            method: PrivateSsoMethod::Saml,
            provider_id: pid.to_string(),
        })
    } else {
        oidc_id.map(|pid| PrivateSsoBinding {
            method: PrivateSsoMethod::Oidc,
            provider_id: pid.to_string(),
        })
    };
    Ok(PrivateSessionRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        kind,
        resource_id: row.try_get::<Uuid, _>("resourceId")?.to_string(),
        user_id: row.try_get::<Uuid, _>("userId")?.to_string(),
        refresh_token,
        created_at: row.try_get("createdAt")?,
        expires_at: row.try_get("refreshTokenExpiresAt")?,
        is_revoked: row.try_get("isRevoked")?,
        sso_binding,
    })
}

impl PgIdentityStore {
    /// The address a page is reached at (`getStatusPageURL`,
    /// `getPublicDashboardUrl`, `getPublicFormUrl`): its usable custom
    /// domain's, else this server's `fallback_path`.
    pub(super) async fn public_address(
        &self,
        domains_table: &str,
        owner: &str,
        resource_id: Uuid,
        fallback_path: &str,
    ) -> Result<String, AuthError> {
        let kept_in = (domains_table, owner);
        let domains = custom_domains_of(&self.pool, kept_in, &[resource_id]).await;
        let domains = domains.map_err(failed)?.remove(&resource_id);
        let addresses = PageAddresses::new(
            &format!("{}{}", self.protocol.as_prefix(), self.host),
            self.issues_free_custom_domain_certificates,
        );
        Ok(addresses.address_of(&domains.unwrap_or_default(), fallback_path))
    }
    /// Reads server email settings and `serverSendingHealth` from `GlobalConfig`.
    pub(super) async fn read_server_email_row(&self) -> Result<Option<PgRow>, AuthError> {
        sqlx::query(
            r#"SELECT "emailServerType", "smtpTransportType", "smtpAuthType",
               "smtpHost", "smtpPort", "smtpUsername", "smtpPassword",
               "smtpFromEmail", "smtpFromName", "smtpClientId", "smtpClientSecret",
               "smtpTokenUrl", "smtpScope",
               "sendgridApiKey", "sendgridFromEmail", "sendgridFromName",
               "amazonSesAuthenticationType", "amazonSesAccessKeyId",
               "amazonSesSecretAccessKey", "amazonSesRegion", "amazonSesFromEmail",
               "mailgunApiKey", "mailgunDomain", "mailgunFromEmail",
               "postmarkServerToken", "postmarkFromEmail",
               "resendApiKey", "resendFromEmail", "serverSendingHealth"
               FROM "GlobalConfig" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)
    }

    /// Whether the server's email is set up, also while nobody can decrypt its secret. Fails only
    /// while the settings cannot be read.
    pub async fn is_email_set_up(&self) -> Result<bool, AuthError> {
        let stored = self.read_server_email_row().await?;
        let config = self.server_email_config_of(stored.as_ref(), "unreadable")?;
        let env = &self.environment;
        Ok(eval_can_send_email_publicly(config.as_ref(), env))
    }

    /// The email settings of [`Self::read_server_email_row`]. A secret that cannot be
    /// decrypted reads as `unreadable`.
    pub(super) fn server_email_config_of(
        &self,
        row: Option<&PgRow>,
        unreadable: &str,
    ) -> Result<Option<ServerEmailConfig>, AuthError> {
        let Some(row) = row else {
            return Ok(None);
        };
        let opt = |col: &str| -> Result<Option<String>, AuthError> {
            row.try_get::<Option<String>, _>(col).map_err(failed)
        };
        let dec = |col: &str| -> Result<Option<String>, AuthError> {
            let stored = opt(col)?;
            Ok(stored.map(|v| self.decrypted(v).unwrap_or_else(|| unreadable.to_string())))
        };
        Ok(Some(ServerEmailConfig {
            email_server_type: opt("emailServerType")?,
            smtp_transport_type: opt("smtpTransportType")?,
            smtp_auth_type: opt("smtpAuthType")?,
            smtp_host: opt("smtpHost")?,
            smtp_port: row.try_get("smtpPort").map_err(failed)?,
            smtp_username: opt("smtpUsername")?,
            smtp_password: dec("smtpPassword")?,
            smtp_from_email: opt("smtpFromEmail")?,
            smtp_from_name: opt("smtpFromName")?,
            smtp_client_id: opt("smtpClientId")?,
            smtp_client_secret: dec("smtpClientSecret")?,
            smtp_token_url: opt("smtpTokenUrl")?,
            smtp_scope: opt("smtpScope")?,
            sendgrid_api_key: dec("sendgridApiKey")?,
            sendgrid_from_email: opt("sendgridFromEmail")?,
            sendgrid_from_name: opt("sendgridFromName")?,
            amazon_ses_authentication_type: opt("amazonSesAuthenticationType")?,
            amazon_ses_access_key_id: opt("amazonSesAccessKeyId")?,
            amazon_ses_secret_access_key: dec("amazonSesSecretAccessKey")?,
            amazon_ses_region: opt("amazonSesRegion")?,
            amazon_ses_from_email: opt("amazonSesFromEmail")?,
            mailgun_api_key: dec("mailgunApiKey")?,
            mailgun_domain: opt("mailgunDomain")?,
            mailgun_from_email: opt("mailgunFromEmail")?,
            postmark_server_token: dec("postmarkServerToken")?,
            postmark_from_email: opt("postmarkFromEmail")?,
            resend_api_key: dec("resendApiKey")?,
            resend_from_email: opt("resendFromEmail")?,
            server_sending_health: row.try_get("serverSendingHealth").map_err(failed)?,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_translates_db_errors_and_keeps_pool_timeouts_503() {
        assert!(matches!(
            translated_db_error(DbError::BadData("bad ref".into())),
            Some(AuthError::BadData(ref m)) if m == "bad ref"
        ));
        assert!(matches!(
            translated_db_error(DbError::NameTaken {
                message: "name taken".into(),
                key_columns: vec!["name".into()],
                constraint: None,
                taken_by: None,
            }),
            Some(AuthError::Refused { ref message, ref details })
                if message == "name taken" && details.get(REFUSAL_CODE_FIELD) == Some(&Value::from("name_taken"))
        ));
        assert!(matches!(
            translated_db_error(DbError::ValueTaken {
                message: "email taken".into(),
                key_columns: vec!["email".into()],
                constraint: None,
                field: Some("email".into()),
                taken_by: None,
            }),
            Some(AuthError::Refused { ref message, ref details })
                if message == "email taken"
                    && details.get(REFUSAL_CODE_FIELD) == Some(&Value::from("value_taken"))
                    && details.get("field") == Some(&Value::from("email"))
        ));
        assert!(matches!(
            translated_db_error(DbError::QueryTimeout("Database query timed out.".into())),
            Some(AuthError::QueryTimeout(_))
        ));
        assert!(translated_db_error(DbError::Database("reset".into())).is_none());
        assert!(matches!(
            failed(sqlx::Error::PoolTimedOut),
            AuthError::ServiceUnavailable(ref m) if m == IDENTITY_STORE_UNAVAILABLE_MESSAGE
        ));
    }

    #[tokio::test]
    async fn failed_translates_postgres_not_null_invalid_uuid_and_timeout(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let bad_uuid = sqlx::query("SELECT $1::uuid")
            .bind("not-a-uuid")
            .execute(&pool)
            .await
            .err()
            .ok_or("expected 22P02")?;
        assert!(matches!(failed(bad_uuid), AuthError::BadData(_)));

        let nn_err = sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, NULL, 'auth-nn', 1, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await
        .err()
        .ok_or("expected 23502")?;
        assert!(matches!(
            failed(nn_err),
            AuthError::BadData(ref m) if m.contains("name is required")
        ));

        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL statement_timeout = '10ms'")
            .execute(&mut *tx)
            .await?;
        let timeout_err = sqlx::query("SELECT pg_sleep(0.2)")
            .execute(&mut *tx)
            .await
            .err()
            .ok_or("expected 57014")?;
        assert!(matches!(failed(timeout_err), AuthError::QueryTimeout(_)));
        Ok(())
    }
}
