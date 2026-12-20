//! [`IdentityStore`] over Node's PostgreSQL tables (#13896): the rows Node's
//! services write and read, as they keep them, so a Rust release and a Node
//! release can share one database.
//!
//! - Accounts are `User` rows; their emailed links' tokens are kept hashed
//!   (`HashedString.hashValue` with the encryption secret), as ou-domain-core's
//!   admin password links keep theirs, so one table serves both.
//! - Sessions are `UserSession` rows whose refresh token is kept hashed the
//!   same way: the token itself is only ever in the answer that set it.
//! - Second steps are `UserTotpAuth`, `UserTwoFactorBackupCode` and
//!   `UserWebAuthn` rows.
//! - Invitations are `TeamMember` rows not yet accepted; the token naming one
//!   is its `_id`.
//! - Single sign-on providers are the `ProjectSSO`, `GlobalSSO`,
//!   `StatusPageSSO`, `DashboardSSO` and `FormSSO` rows (and their OIDC
//!   twins); an OIDC client secret is kept encrypted (`encrypted: true`).
//! - The private users and sessions of status pages, dashboards and forms are
//!   their own tables'.
//!
//! What Node keeps elsewhere is not here: a confirmation that a session is
//! its person's is kept in the cache (`Reauthentication`), and an OIDC
//! provider's authorization endpoint is read from its discovery document.

use crate::account_links::hash_link_token;
use crate::attribution::{SignUpAttribution, UtmAttribution};
use crate::first_admin::FIRST_ACCOUNT_LOCK_SQL;
use crate::identity_provider_sign_out::OidcSessionSignIn;
use crate::passkeys::StoredWebAuthnCredential;
use crate::request_origin::{
    build_session_additional_info, read_sign_in_again_reauthenticated_at, truncate_short_text,
    RequestDeviceInfo, SHORT_TEXT_LIMIT,
};
use crate::saml::{
    filter_project_teams, GlobalSsoAttachment, SamlSigningKey, SsoTeamMembershipOutcome,
    SAML_SIGNING_CERTIFICATE_COMMON_NAME, UNUSABLE_SAML_SIGNING_KEY_MESSAGE,
};
use crate::server_sending::{
    can_send_email_publicly as eval_can_send_email_publicly,
    is_email_known_not_set_up as eval_is_email_known_not_set_up, ServerEmailConfig,
};
use crate::session_audit::{SessionAudit, SessionKind};
use crate::store::{
    CreateSessionInput, DiscoveredProtocol, DiscoveredProvider, EmailVerificationTokenRecord,
    GlobalAuthSettings, IdentityStore, InvitationRecord, OidcProviderConfig, PrivateResourceConfig,
    PrivateResourceDetails, PrivateResourceKind, PrivateSessionRecord, PrivateSsoBinding,
    PrivateSsoMethod, PrivateUserRecord, ProjectSignInRule, ResellerRecord, SamlProviderConfig,
    SamlSessionSignIn, SessionRenewal, SignUpInvitationDetails, SignUpProfile,
    TotpAuthenticatorRecord, UserRecord, UserSessionRecord, UserSsoProject,
};
use crate::{AuthConfig, AuthError, HttpProtocol};
use async_trait::async_trait;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::milestones::{ProjectMilestones, ProjectMilestonesRelay};
use ou_db_pg::AccessChangeRelay;
use ou_db_pg::{AccessChange, AccessChangeAnnouncer, AuditEmitter, Slug};
use ou_wire::pagination::LIMIT_PER_PROJECT;
use parking_lot::RwLock;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgExecutor, PgPool, Postgres, QueryBuilder, Row};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

/// What a request is told when the database cannot be read or written.
pub const IDENTITY_STORE_UNAVAILABLE_MESSAGE: &str =
    "Your request could not be completed right now. Please try again in a few minutes.";

/// How long a session's refresh token lives from its last use
/// (`DEFAULT_SESSION_IDLE_DAYS`, `PRIVATE_USER_SESSION_IDLE_DAYS`).
pub const SESSION_IDLE_DAYS: i64 = 30;

/// The longest "Sign readers out after" a status page may set, in hours (Node's
/// `MAX_PRIVATE_USER_SESSION_LENGTH_IN_HOURS`): a value outside 1 to this is no limit.
const MAX_PRIVATE_USER_SESSION_LENGTH_IN_HOURS: i64 = 24 * 365;

/// Why a reader's session past its page's "Sign readers out after" is ended (Node's
/// `STATUS_PAGE_SESSION_SIGN_IN_NO_LONGER_ACCEPTED_REASON`).
pub const SIGN_IN_NO_LONGER_ACCEPTED_REASON: &str =
    "Its sign-in is no longer accepted by the status page";

/// Where an encrypted column's ciphertext starts (`ENCRYPTED_VALUE_PREFIX`):
/// `Salted__`, as CryptoJS writes it, in base64.
const ENCRYPTED_VALUE_PREFIX: &str = "U2FsdGVkX1";

/// Why a session ended, as Node keeps it (`SESSION_END_CAUSE_REVOKED_REASONS`):
/// a sign-out, here or at the identity provider, and a reset password.
const SIGNED_OUT: &str = "User logout";
const PASSWORD_RESET: &str = "Password reset";

/// The same, a private page's reader who signed out (`STATUS_PAGE_SESSION_SIGNED_OUT_REASON`).
const READER_SIGNED_OUT: &str = "User logged out";

/// Who a row OneUptime writes on its own is created by (`RecordActorType.System`).
const SYSTEM_ACTOR: &str = "System";

const USER_COLUMNS: &str = r#""_id", "email", "name", "timezone", "clockFormat", "profilePictureId",
    "password", "passwordSalt", "isPasswordGenerated", "isEmailVerified", "isBlocked",
    "isMasterAdmin", "enableTwoFactorAuth", "resetPasswordToken", "resetPasswordExpires",
    "magicLinkToken", "magicLinkExpires""#;

const SESSION_COLUMNS: &str = r#""_id", "userId", "refreshTokenExpiresAt", "isRevoked",
    "userAgent", "ipAddress", "deviceName", "deviceType", "deviceOS", "deviceBrowser",
    "createdAt", "lastActiveAt", "additionalInfo", "identityProviderSignOut""#;

const WEBAUTHN_COLUMNS: &str =
    r#""_id", "userId", "name", "credentialId", "publicKey", "counter", "transports", "isPasskey""#;

const TOTP_COLUMNS: &str =
    r#""_id", "userId", "name", "twoFactorSecret", "twoFactorOtpUrl", "isVerified""#;

const INVITATION_QUERY: &str = r#"SELECT m."_id", m."projectId", m."teamId",
    COALESCE(u."email", m."inviteeEmail") AS "email", m."hasAcceptedInvitation"
    FROM "TeamMember" m LEFT JOIN "User" u ON u."_id" = m."userId"
    WHERE m."deletedAt" IS NULL"#;

/// Observer notified after a new user account is committed into `"User"` (for server-side
/// product analytics and outbound `sign_up` marketing events, `#15568`).
pub trait AccountCreatedObserver: Send + Sync {
    /// Called right after `user` is committed. Implementations must be fire-and-forget.
    fn on_account_created(
        &self,
        user: &UserRecord,
        has_password: bool,
        attribution: Option<&SignUpAttribution>,
    );
}

/// [`IdentityStore`] over Node's tables, through `pool`.
pub struct PgIdentityStore {
    pool: PgPool,
    encryption_secret: String,
    host: String,
    protocol: HttpProtocol,
    issues_free_custom_domain_certificates: bool,
    first_account_setup_token: RwLock<Option<String>>,
    /// Where the sessions it ends are announced (`RealtimeAccessChanges.announce`): nowhere
    /// until [`PgIdentityStore::with_access_changes`] says.
    access_changes: Option<Arc<dyn AccessChangeAnnouncer>>,
    /// Who the sign-ins and the ends of sessions are recorded by: nobody until
    /// [`PgIdentityStore::with_audit_log`] says.
    session_audit: Option<SessionAudit>,
    /// Observer notified when a new account row is committed (`#15568`).
    account_created: Option<Arc<dyn AccountCreatedObserver>>,
    milestones: ProjectMilestonesRelay,
}

/// The pool, the secret and the setup token are not printed.
impl std::fmt::Debug for PgIdentityStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgIdentityStore")
            .field("host", &self.host)
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

impl PgIdentityStore {
    /// A store over `pool`'s database, hashing and encrypting with `config`'s
    /// encryption secret and addressing private pages on `config`'s host.
    pub fn new(pool: PgPool, config: &AuthConfig) -> Self {
        Self {
            pool,
            encryption_secret: config.encryption_secret.clone(),
            host: config.host.clone(),
            protocol: config.protocol,
            issues_free_custom_domain_certificates: false,
            first_account_setup_token: RwLock::new(None),
            access_changes: None,
            session_audit: None,
            account_created: None,
            milestones: ProjectMilestonesRelay::new(),
        }
    }

    /// Registers an [`AccountCreatedObserver`] invoked after a new account is committed.
    pub fn with_account_created_observer(
        mut self,
        observer: Arc<dyn AccountCreatedObserver>,
    ) -> Self {
        self.account_created = Some(observer);
        self
    }

    fn notify_account_created(&self, user: &UserRecord, attribution: Option<&SignUpAttribution>) {
        if let Some(observer) = &self.account_created {
            observer.on_account_created(user, !user.password_hash.is_empty(), attribution);
        }
    }

    /// Wires a shared [`ProjectMilestones`] recorder (`#14805`).
    pub fn with_milestones(self, milestones: Arc<ProjectMilestones>) -> Self {
        self.milestones.fill(milestones);
        self
    }

    fn milestones(&self) -> Arc<ProjectMilestones> {
        if let Some(existing) = self.milestones.get() {
            return Arc::clone(existing);
        }
        let created = Arc::new(ProjectMilestones::new(
            self.pool.clone(),
            AccessChangeRelay::new(),
            None,
        ));
        let _ = self.milestones.fill(created);
        self.milestones.get().cloned().unwrap_or_else(|| {
            Arc::new(ProjectMilestones::new(
                self.pool.clone(),
                AccessChangeRelay::new(),
                None,
            ))
        })
    }

    /// The same store, recording with `recorder` who signs in and how each session it ends
    /// ended, in the audit log (issues #6762 and #6790).
    pub fn with_audit_log(mut self, recorder: Arc<dyn AuditEmitter>) -> Self {
        self.session_audit = Some(SessionAudit::new(self.pool.clone(), recorder));
        self
    }

    /// Records the sign-in of a session just made.
    async fn record_sign_in(&self, kind: SessionKind, session_id: Uuid) {
        if let Some(audit) = &self.session_audit {
            audit.signed_in(kind, session_id).await;
        }
    }

    /// Records the ends of a private page's sessions just ended: a status page's, whose project's
    /// audit log says which of its readers signed in. A dashboard's and a form's are not
    /// recorded.
    async fn record_readers_ended(&self, kind: PrivateResourceKind, ended: &[Uuid]) {
        if let (Some(audit), PrivateResourceKind::StatusPage) = (&self.session_audit, kind) {
            audit
                .ended(SessionKind::StatusPageReader, ended, None)
                .await;
        }
    }

    /// The same store, announcing on `announcer` the sessions it ends: they end on every
    /// server at once, as Node's `UserSessionService` ends them.
    pub fn with_access_changes(mut self, announcer: Arc<dyn AccessChangeAnnouncer>) -> Self {
        self.access_changes = Some(announcer);
        self
    }

    /// `UserSessionService.endSessionsEverywhere`: the sessions a write has just ended
    /// (`ended`) are refused at once on every server, and the live updates opened with them
    /// end. None ended, nothing is said. Each end then goes into the audit log.
    async fn end_sessions_everywhere(&self, ended: Vec<Uuid>) {
        self.announce_ended(&ended).await;
        self.record_ended(&ended).await;
    }

    /// The announcement of [`Self::end_sessions_everywhere`] alone.
    async fn announce_ended(&self, ended: &[Uuid]) {
        let Some(announcer) = self.access_changes.as_ref().filter(|_| !ended.is_empty()) else {
            return;
        };
        let session_ids = ended.iter().map(Uuid::to_string).collect();
        let change = AccessChange::SessionsEnded {
            user_id: None,
            session_ids: Some(session_ids),
        };
        announcer.announce(change).await;
    }

    /// The audit log entries of [`Self::end_sessions_everywhere`] alone.
    async fn record_ended(&self, ended: &[Uuid]) {
        if let (Some(audit), false) = (&self.session_audit, ended.is_empty()) {
            audit.ended(SessionKind::User, ended, None).await;
        }
    }

    /// The token the installer's first sign-up must carry
    /// (`FirstAdminSetupToken.getToken`), when this server is set up with one.
    pub fn with_first_account_setup_token(self, token: Option<String>) -> Self {
        *self.first_account_setup_token.write() = token;
        self
    }

    /// Whether this server orders certificates for custom domains itself
    /// (`issuesFreeCustomDomainCertificates`): a domain whose name points
    /// here then serves a page only once its certificate is in.
    pub fn with_free_custom_domain_certificates(mut self, issues: bool) -> Self {
        self.issues_free_custom_domain_certificates = issues;
        self
    }

    fn hash(&self, token: &str) -> String {
        hash_link_token(token, &self.encryption_secret)
    }

    /// `value` as Node reads an encrypted column: decrypted when it is
    /// ciphertext, as written when it was kept before its column was.
    fn decrypt(&self, value: String) -> String {
        if !value.starts_with(ENCRYPTED_VALUE_PREFIX) {
            return value;
        }
        ou_crypto::decrypt(&value, &self.encryption_secret).unwrap_or_default()
    }
}

/// The ID `text` names, if it is one: a row's `_id` is a UUID, so no row has another.
fn id_of(text: &str) -> Option<Uuid> {
    Uuid::parse_str(text.trim()).ok()
}

/// Whether the server has no account to sign in to yet, and no project
/// either: one whose accounts were emptied out from under its projects is not
/// a new one.
const IS_AWAITING_FIRST_ACCOUNT_SQL: &str = r#"
    SELECT NOT EXISTS (SELECT 1 FROM "User" WHERE "deletedAt" IS NULL)
       AND NOT EXISTS (SELECT 1 FROM "Project" WHERE "deletedAt" IS NULL)"#;

/// Saves `user` as a new account, with the visitor attribution its sign-up
/// carried.
async fn insert_account(
    executor: impl PgExecutor<'_>,
    mut user: UserRecord,
    attribution: Option<&SignUpAttribution>,
) -> Result<UserRecord, AuthError> {
    let none = SignUpAttribution::default();
    let attr = attribution.unwrap_or(&none);
    user.email = user.email.trim().to_ascii_lowercase();
    let id = id_of(&user.id)
        .ok_or_else(|| AuthError::BadData("An account's ID must be a UUID.".to_string()))?;
    let slug = Slug::get_slug(nonempty(&user.name).unwrap_or("user"), Some(100));
    let profile_picture = user.profile_pic_id.as_deref().and_then(id_of);
    let click_ids = attr.click_ids.clone().map(Value::Object);
    let first_touch = attr.first_touch.clone().map(Value::Object);
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "timezone", "profilePictureId",
           "password", "passwordSalt", "isPasswordGenerated", "isEmailVerified", "isBlocked",
           "isMasterAdmin", "enableTwoFactorAuth", "resetPasswordToken",
           "resetPasswordExpires", "magicLinkToken", "magicLinkExpires", "version",
           "createdByActorType", "clockFormat",
           "utmSource", "utmMedium", "utmCampaign", "utmTerm", "utmContent", "utmUrl",
           "utmId", "utmSourcePlatform", "utmCreativeFormat", "utmMarketingTactic",
           "gadSource", "gadCampaignId", "clickIds", "firstTouchAttribution",
           "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
           $17, 1, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30, $31,
           $32, $33, now(), now())"#,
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
    .execute(executor)
    .await
    .map_err(failed)?;
    Ok(user)
}

/// A stored SAML signing key that does not read, or whose certificate is not of it.
fn unusable_saml_signing_key() -> AuthError {
    tracing::error!("{UNUSABLE_SAML_SIGNING_KEY_MESSAGE}");
    AuthError::ServiceUnavailable(UNUSABLE_SAML_SIGNING_KEY_MESSAGE.to_string())
}

fn failed(err: sqlx::Error) -> AuthError {
    tracing::warn!(error = %err, "The identity store could not read or write its database.");
    AuthError::ServiceUnavailable(IDENTITY_STORE_UNAVAILABLE_MESSAGE.to_string())
}

fn flag(row: &PgRow, column: &str) -> Result<bool, sqlx::Error> {
    Ok(row.try_get::<Option<bool>, _>(column)?.unwrap_or(false))
}

fn text(row: &PgRow, column: &str) -> Result<String, sqlx::Error> {
    Ok(row
        .try_get::<Option<String>, _>(column)?
        .unwrap_or_default())
}

fn uuid_text(row: &PgRow, column: &str) -> Result<Option<String>, sqlx::Error> {
    Ok(row
        .try_get::<Option<Uuid>, _>(column)?
        .map(|id| id.to_string()))
}

fn nonempty(value: &str) -> Option<&str> {
    (!value.is_empty()).then_some(value)
}

fn user_of(row: &PgRow) -> Result<UserRecord, sqlx::Error> {
    Ok(UserRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        email: text(row, "email")?,
        name: text(row, "name")?,
        timezone: row.try_get("timezone")?,
        clock_format: row.try_get("clockFormat")?,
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
    fn session_of(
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
    fn oidc_sign_in_of(&self, record: &Value) -> Option<OidcSessionSignIn> {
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
    /// encrypted).
    fn saml_sign_in_of(&self, record: &Value) -> Option<SamlSessionSignIn> {
        let provider_type = record.get("providerType")?.as_str()?;
        if provider_type != "ProjectSSO" && provider_type != "GlobalSSO" {
            return None;
        }
        Some(SamlSessionSignIn {
            provider_type: provider_type.to_string(),
            provider_id: record.get("providerId")?.as_str()?.to_string(),
            name_id: self.decrypt(record.get("nameId")?.as_str()?.to_string()),
            session_index: record
                .get("sessionIndex")
                .and_then(Value::as_str)
                .map(|index| self.decrypt(index.to_string())),
        })
    }

    async fn find_user_where(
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

    /// Ends the live sessions `condition` names, kept with `reason` as
    /// Node's `revokeSessionById` keeps them (`SESSION_END_CAUSE_REVOKED_REASONS`),
    /// and announces them in the order `updateBy` hands them to `onUpdateSuccess`:
    /// newest first.
    async fn set_revoked(
        &self,
        condition: &str,
        binds: &[Uuid],
        reason: &str,
    ) -> Result<usize, AuthError> {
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
        let ended: Vec<Uuid> = query
            .bind(reason)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        let count = ended.len();
        self.end_sessions_everywhere(ended).await;
        Ok(count)
    }
}

fn webauthn_of(row: &PgRow) -> Result<StoredWebAuthnCredential, sqlx::Error> {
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
        is_passkey: flag(row, "isPasskey")?,
        name: row.try_get("name")?,
        transports: serde_json::from_str(&transports).unwrap_or_default(),
    })
}

fn totp_of(row: &PgRow) -> Result<TotpAuthenticatorRecord, sqlx::Error> {
    Ok(TotpAuthenticatorRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        user_id: uuid_text(row, "userId")?.unwrap_or_default(),
        name: row.try_get("name")?,
        secret: row.try_get("twoFactorSecret")?,
        otp_url: row.try_get("twoFactorOtpUrl")?,
        is_verified: row.try_get("isVerified")?,
    })
}

fn invitation_of(row: &PgRow) -> Result<InvitationRecord, sqlx::Error> {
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

/// One of the tables a kind of provider is kept in.
struct ProviderTable {
    table: &'static str,
    /// The column naming whose provider it is; none for a server-wide one.
    owner: Option<&'static str>,
    /// The project provider's teams (`ProjectSsoTeam`): table and its column.
    teams: Option<(&'static str, &'static str)>,
    /// A server-wide provider's projects and their teams: the attachment
    /// table, its provider column, the teams table and its attachment column.
    attachments: Option<(&'static str, &'static str, &'static str, &'static str)>,
    /// Whether its rows say how to sign out of the provider.
    has_sign_out: bool,
}

const SAML_TABLES: [ProviderTable; 5] = [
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

const OIDC_TABLES: [ProviderTable; 5] = [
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
    fn select(&self, columns: &str) -> String {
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
        format!(
            r#"SELECT {columns}, {owner} AS "ownerId", {sign_out} AS "signsOut",
               {sign_up} AS "noSignUp" FROM "{}" WHERE "deletedAt" IS NULL"#,
            self.table
        )
    }
}

const SAML_COLUMNS: &str = r#""_id", "name", "description", "isEnabled", "signOnURL",
    "issuerURL", "publicCertificate""#;

const OIDC_COLUMNS: &str = r#""_id", "name", "description", "isEnabled", "discoveryURL",
    "issuerURL", "clientId", "clientSecret", "scopes", "emailClaimName""#;

impl PgIdentityStore {
    /// When a status page reader's session ends by its page's "Sign readers out after" (Node's
    /// `getPrivateUserSessionEndsAt`): its sign-in plus that many hours, or `None` for another
    /// kind of page, a page with no limit, or a value outside what can be written.
    async fn private_session_ends_at(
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
    async fn read_instance_saml_signing_key(&self) -> Result<Option<SamlSigningKey>, AuthError> {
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
        let private_key = ou_crypto::decrypt_strict(&stored, &self.encryption_secret)
            .ok_or_else(unusable_saml_signing_key)?;
        let key = SamlSigningKey::from_pem(&private_key, &certificate)
            .map_err(|_| unusable_saml_signing_key())?;
        if !key.is_certificate_of_key() {
            return Err(unusable_saml_signing_key());
        }
        Ok(Some(key))
    }

    async fn provider_rows(
        &self,
        table: &ProviderTable,
        columns: &str,
        condition: &str,
        bind: Option<Uuid>,
    ) -> Result<Vec<PgRow>, AuthError> {
        let sql = format!(
            r#"{} AND {condition} ORDER BY "createdAt""#,
            table.select(columns)
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        if let Some(bind) = bind {
            query = query.bind(bind);
        }
        query.fetch_all(&self.pool).await.map_err(failed)
    }

    /// The provider's teams (`ProjectSsoTeam`), or a server-wide one's projects.
    async fn provider_teams(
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

    async fn saml_of(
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
                sign_on_url: row.try_get("signOnURL")?,
                sign_out_url,
                sign_out_of_identity_provider: row.try_get("signsOut")?,
                issuer_url: row.try_get("issuerURL")?,
                public_certificate_pem: row.try_get("publicCertificate")?,
                default_team_ids,
                disable_sign_up_with_sso: row.try_get("noSignUp")?,
                global_attachments,
            })
        };
        read().map_err(failed)
    }

    async fn oidc_of(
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
                discovery_url: row.try_get("discoveryURL")?,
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

    async fn saml_providers(
        &self,
        tables: &[&ProviderTable],
        condition: &str,
        bind: Option<Uuid>,
    ) -> Result<Vec<SamlProviderConfig>, AuthError> {
        let mut found = Vec::new();
        for table in tables {
            for row in self
                .provider_rows(table, SAML_COLUMNS, condition, bind)
                .await?
            {
                found.push(self.saml_of(table, &row).await?);
            }
        }
        Ok(found)
    }

    async fn oidc_providers(
        &self,
        tables: &[&ProviderTable],
        condition: &str,
        bind: Option<Uuid>,
    ) -> Result<Vec<OidcProviderConfig>, AuthError> {
        let mut found = Vec::new();
        for table in tables {
            for row in self
                .provider_rows(table, OIDC_COLUMNS, condition, bind)
                .await?
            {
                found.push(self.oidc_of(table, &row).await?);
            }
        }
        Ok(found)
    }

    async fn is_pg_private_session_sso_valid(
        &self,
        kind: PrivateResourceKind,
        session: &PrivateSessionRecord,
    ) -> Result<bool, AuthError> {
        let tables = private_tables(kind);
        let Some(resource_uuid) = id_of(&session.resource_id) else {
            return Ok(false);
        };
        match session.sso_binding.as_ref() {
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
                if sign_ins_ended_at.is_some_and(|ended| ended > session.created_at) {
                    return Ok(false);
                }
                Ok(true)
            }
            // One no provider signed in counts while the resource does not require single
            // sign-on, however else it signs its users in, and while it is there.
            None => {
                let details = <Self as IdentityStore>::find_private_resource_details(
                    self,
                    kind,
                    &session.resource_id,
                )
                .await?;
                Ok(details.is_some_and(|details| details.config.allow_password_sign_in))
            }
        }
    }
}

fn scoped(tables: &[ProviderTable; 5]) -> Vec<&ProviderTable> {
    tables.iter().filter(|t| t.owner.is_some()).collect()
}

fn owned_by(owner_id: &str) -> Option<Uuid> {
    id_of(owner_id)
}

// ============================================================================
// Status pages, dashboards and forms
// ============================================================================

/// Where a kind of private resource, its users and their sessions are kept.
struct PrivateTables {
    resource: &'static str,
    owner: &'static str,
    users: &'static str,
    sessions: &'static str,
    session_user: &'static str,
    /// SAML provider FK column on `sessions` (`statusPageSsoId` / `dashboardSsoId` / `formSsoId`).
    sso_col: &'static str,
    /// OIDC provider FK column on `sessions` (`statusPageOidcId` / `dashboardOidcId` / `formOidcId`).
    oidc_col: &'static str,
    /// SAML provider table (`StatusPageSSO` / `DashboardSSO` / `FormSSO`).
    sso_table: &'static str,
    /// OIDC provider table (`StatusPageOIDC` / `DashboardOIDC` / `FormOIDC`).
    oidc_table: &'static str,
    /// Its users sign in with emailed links (`magicLinkToken`): status pages only.
    has_magic_links: bool,
    /// Where a session's `additionalInfo` marks it as a sign-in's one-time
    /// login code rather than a session (`LOGIN_CODE_PURPOSE_KEY`).
    login_code_key: &'static str,
    /// The column of the resource that says after how many hours it signs its readers out
    /// (`privateUserSessionLengthInHours`): a status page's only.
    session_hours: Option<&'static str>,
}

fn private_tables(kind: PrivateResourceKind) -> PrivateTables {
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

const PRIVATE_KINDS: [PrivateResourceKind; 3] = [
    PrivateResourceKind::StatusPage,
    PrivateResourceKind::Dashboard,
    PrivateResourceKind::Form,
];

impl PrivateTables {
    /// How long a session of the resource `alias` may last, as an interval: `NULL`, no limit,
    /// for one that sets none. A value outside what can be written - a whole number of hours
    /// from one to a year - is no limit either.
    fn session_length_sql(&self, alias: &str) -> String {
        self.session_hours
            .map_or("NULL::interval".to_string(), |column| {
                format!(
                    r#"(CASE WHEN {alias}."{column}" BETWEEN 1 AND 8760
                        THEN make_interval(hours => {alias}."{column}"::integer) END)"#
                )
            })
    }

    fn user_columns(&self) -> String {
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

fn private_user_of(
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

fn private_session_of(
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

/// A custom domain a page may be linked by (`CustomDomainForLink`).
struct CustomDomain {
    full_domain: String,
    is_ssl_provisioned: bool,
    is_custom_certificate: bool,
    is_cname_verified: bool,
}

/// The domain a page is linked by, if any (`UsableCustomDomain.pick`): one
/// whose certificate is in, else one with its own certificate whose name
/// points here, else - where this server orders no certificates itself -
/// one whose name points here.
fn usable_custom_domain(
    domains: &[CustomDomain],
    issues_free_certificates: bool,
) -> Option<&CustomDomain> {
    let named: Vec<&CustomDomain> = domains
        .iter()
        .filter(|d| !d.full_domain.is_empty())
        .collect();
    named
        .iter()
        .find(|d| d.is_ssl_provisioned)
        .or_else(|| {
            named
                .iter()
                .find(|d| d.is_custom_certificate && d.is_cname_verified)
        })
        .or_else(|| {
            (!issues_free_certificates)
                .then(|| named.iter().find(|d| d.is_cname_verified))
                .flatten()
        })
        .copied()
}

impl PgIdentityStore {
    /// The address a page is reached at (`getStatusPageURL`,
    /// `getPublicDashboardUrl`, `getPublicFormUrl`): its usable custom
    /// domain's, else this server's `fallback_path`.
    async fn public_address(
        &self,
        domains_table: &str,
        owner: &str,
        resource_id: Uuid,
        fallback_path: &str,
    ) -> Result<String, AuthError> {
        let sql = format!(
            r#"SELECT "fullDomain", "isSslProvisioned", "isCustomCertificate", "isCnameVerified"
               FROM "{domains_table}" WHERE "{owner}" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC"#
        );
        let mut domains = Vec::new();
        for row in sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(resource_id)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?
        {
            let read = || -> Result<CustomDomain, sqlx::Error> {
                Ok(CustomDomain {
                    full_domain: row.try_get("fullDomain")?,
                    is_ssl_provisioned: row.try_get("isSslProvisioned")?,
                    is_custom_certificate: row.try_get("isCustomCertificate")?,
                    is_cname_verified: row.try_get("isCnameVerified")?,
                })
            };
            domains.push(read().map_err(failed)?);
        }
        if let Some(domain) =
            usable_custom_domain(&domains, self.issues_free_custom_domain_certificates)
        {
            let protocol = if domain.is_ssl_provisioned || domain.is_custom_certificate {
                "https://"
            } else {
                self.protocol.as_prefix()
            };
            return Ok(format!("{protocol}{}", domain.full_domain));
        }
        Ok(format!(
            "{}{}{fallback_path}",
            self.protocol.as_prefix(),
            self.host
        ))
    }
    /// Reads server email settings and `serverSendingHealth` from `GlobalConfig`.
    async fn read_server_email_config(&self) -> Result<Option<ServerEmailConfig>, AuthError> {
        let row = sqlx::query(
            r#"SELECT "emailServerType", "smtpTransportType", "smtpAuthType",
               "smtpHost", "smtpPort", "smtpUsername", "smtpPassword",
               "smtpFromEmail", "smtpFromName", "smtpClientId", "smtpClientSecret",
               "smtpTokenUrl", "sendgridApiKey", "sendgridFromEmail", "sendgridFromName",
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
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let opt = |col: &str| -> Result<Option<String>, AuthError> {
            row.try_get::<Option<String>, _>(col).map_err(failed)
        };
        let dec = |col: &str| -> Result<Option<String>, AuthError> {
            Ok(opt(col)?.map(|v| self.decrypt(v)))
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

// ============================================================================
// The store
// ============================================================================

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
            r#"INSERT INTO "InstanceSamlSigningKey" ("_id", "privateKey", "certificate", "version")
               VALUES ($1, $2, $3, 1)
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
        let env = ou_config::EnvSource::new();
        match self.read_server_email_config().await {
            Ok(config) => Ok(eval_can_send_email_publicly(config.as_ref(), &env)),
            Err(error) => {
                tracing::warn!(%error, "Could not read server email sending status.");
                Ok(false)
            }
        }
    }

    async fn is_email_known_not_set_up(&self) -> Result<bool, AuthError> {
        let env = ou_config::EnvSource::new();
        match self.read_server_email_config().await {
            Ok(config) => Ok(eval_is_email_known_not_set_up(config.as_ref(), &env)),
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
        let slug = Slug::get_slug(nonempty(&user.name).unwrap_or("user"), Some(100));
        let profile_picture = user.profile_pic_id.as_deref().and_then(id_of);
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "timezone", "profilePictureId",
               "password", "passwordSalt", "isPasswordGenerated", "isEmailVerified", "isBlocked",
               "isMasterAdmin", "enableTwoFactorAuth", "resetPasswordToken",
               "resetPasswordExpires", "magicLinkToken", "magicLinkExpires", "version",
               "createdByActorType", "clockFormat", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
               $17, 1, $18, $19, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "email" = EXCLUDED."email",
               "name" = EXCLUDED."name", "timezone" = EXCLUDED."timezone",
               "clockFormat" = EXCLUDED."clockFormat",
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
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(user)
    }

    async fn update_user(&self, read: &UserRecord, changed: &UserRecord) -> Result<(), AuthError> {
        let Some(id) = id_of(&read.id) else {
            return Ok(());
        };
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
        update
            .push(r#" WHERE "_id" = "#)
            .push_bind(id)
            .push(r#" AND "deletedAt" IS NULL"#);
        update.build().execute(&self.pool).await.map_err(failed)?;
        Ok(())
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

    async fn get_user_attribution(
        &self,
        user_id: &str,
    ) -> Result<Option<SignUpAttribution>, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "utmSource", "utmMedium", "utmCampaign", "utmTerm", "utmContent", "utmUrl",
               "utmId", "utmSourcePlatform", "utmCreativeFormat", "utmMarketingTactic",
               "gadSource", "gadCampaignId", "clickIds", "firstTouchAttribution"
               FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let utm = UtmAttribution {
            utm_source: row.try_get("utmSource").map_err(failed)?,
            utm_medium: row.try_get("utmMedium").map_err(failed)?,
            utm_campaign: row.try_get("utmCampaign").map_err(failed)?,
            utm_term: row.try_get("utmTerm").map_err(failed)?,
            utm_content: row.try_get("utmContent").map_err(failed)?,
            utm_url: row.try_get("utmUrl").map_err(failed)?,
            utm_id: row.try_get("utmId").map_err(failed)?,
            utm_source_platform: row.try_get("utmSourcePlatform").map_err(failed)?,
            utm_creative_format: row.try_get("utmCreativeFormat").map_err(failed)?,
            utm_marketing_tactic: row.try_get("utmMarketingTactic").map_err(failed)?,
            gad_source: row.try_get("gadSource").map_err(failed)?,
            gad_campaign_id: row.try_get("gadCampaignId").map_err(failed)?,
        };
        let click_ids: Option<Value> = row.try_get("clickIds").map_err(failed)?;
        let first_touch: Option<Value> = row.try_get("firstTouchAttribution").map_err(failed)?;
        let attr = SignUpAttribution {
            utm,
            click_ids: click_ids.and_then(|v| match v {
                Value::Object(map) if !map.is_empty() => Some(map),
                _ => None,
            }),
            first_touch: first_touch.and_then(|v| match v {
                Value::Object(map) if !map.is_empty() => Some(map),
                _ => None,
            }),
        };
        Ok(attr.has_stored_values().then_some(attr))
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

    async fn get_user_signup_profile(
        &self,
        user_id: &str,
    ) -> Result<Option<SignUpProfile>, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(None);
        };
        type ProfileRow = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let row: Option<ProfileRow> = sqlx::query_as(
            r#"SELECT "companyName", "companyPhoneNumber", "jobRole", "companySize", "referral"
               FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some((company_name, company_phone_number, job_role, company_size, referral)) = row
        else {
            return Ok(None);
        };
        let profile = SignUpProfile {
            company_name,
            company_phone_number,
            job_role,
            company_size,
            referral,
        };
        Ok(profile.has_values().then_some(profile))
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
    ) -> Result<Option<(String, UserRecord)>, AuthError> {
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
        let Some((old_email, Some(pending))) = row else {
            return Ok(None);
        };
        if !pending.trim().eq_ignore_ascii_case(&normalized) {
            return Ok(None);
        }
        sqlx::query(
            r#"UPDATE "User"
               SET "email" = $2,
                   "newUnverifiedTemporaryEmail" = NULL,
                   "isEmailVerified" = true,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(&normalized)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        let Some(updated) = self.find_user_by_id(user_id).await? else {
            return Ok(None);
        };
        Ok(Some((old_email, updated)))
    }

    async fn has_pending_team_invitation(&self, user_id: &str) -> Result<bool, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(false);
        };
        let exists: Option<i32> = sqlx::query_scalar(
            r#"SELECT 1 FROM "TeamMember"
               WHERE "userId" = $1 AND "hasAcceptedInvitation" = false AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(exists.is_some())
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
            r#"SELECT {SESSION_COLUMNS} FROM "UserSession" WHERE "refreshToken" = $1
               AND "isRevoked" = false AND "deletedAt" IS NULL LIMIT 1"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.hash(refresh_token))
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
        renewal: &SessionRenewal,
    ) -> Result<Option<UserSessionRecord>, AuthError> {
        // `renewSessionWithNewRefreshToken`: a new token, live for the idle
        // window from now, with the activity the renewal decided, in one
        // conditional update.
        let renewed = Uuid::new_v4().to_string();
        let sql = format!(
            r#"UPDATE "UserSession" SET "refreshToken" = $1, "refreshTokenExpiresAt" = $2,
               "lastActiveAt" = $3, "userAgent" = COALESCE($4, "userAgent"),
               "ipAddress" = COALESCE($5, "ipAddress"),
               "deviceName" = COALESCE($6, "deviceName"),
               "deviceType" = COALESCE($7, "deviceType"),
               "deviceOS" = COALESCE($8, "deviceOS"),
               "deviceBrowser" = COALESCE($9, "deviceBrowser"),
               "additionalInfo" = COALESCE("additionalInfo", '{{}}'::jsonb)
                   || jsonb_build_object('reportsActivityWhileInUse', $10::boolean),
               "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $11::uuid AND "isRevoked" = false AND "deletedAt" IS NULL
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
        self.record_ended(&newly).await;
        Ok(())
    }

    async fn session_end_reason(&self, refresh_token: &str) -> Result<Option<String>, AuthError> {
        let reason: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "revokedReason" FROM "UserSession" WHERE "refreshToken" = $1
               AND "isRevoked" = true AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(self.hash(refresh_token))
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
    ) -> Result<bool, AuthError> {
        let Some(id) = id_of(session_id) else {
            return Ok(false);
        };
        let revoked = match user_id {
            Some(user_id) => match id_of(user_id) {
                Some(user) => {
                    let condition = r#""_id" = $1 AND "userId" = $2"#;
                    self.set_revoked(condition, &[id, user], SIGNED_OUT).await?
                }
                None => 0,
            },
            None => self.set_revoked(r#""_id" = $1"#, &[id], SIGNED_OUT).await?,
        };
        Ok(revoked > 0)
    }

    async fn revoke_other_sessions(
        &self,
        user_id: &str,
        except_session_id: &str,
    ) -> Result<usize, AuthError> {
        let (Some(user), Some(except)) = (id_of(user_id), id_of(except_session_id)) else {
            return Ok(0);
        };
        let condition = r#""userId" = $1 AND "_id" <> $2"#;
        self.set_revoked(condition, &[user, except], SIGNED_OUT)
            .await
    }

    async fn revoke_all_sessions(&self, user_id: &str) -> Result<usize, AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(0);
        };
        // Only a reset password ends them all (`revokeAllSessionsByUserId`).
        self.set_revoked(r#""userId" = $1"#, &[user], PASSWORD_RESET)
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
            "nameId": ou_crypto::encrypt(&sign_in.name_id, &self.encryption_secret),
        });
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
            .map(totp_of)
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
        sqlx::query(
            r#"INSERT INTO "UserTotpAuth" ("_id", "userId", "name", "twoFactorSecret",
               "twoFactorOtpUrl", "isVerified", "version", "createdByActorType", "createdAt",
               "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, $7, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
               "isVerified" = EXCLUDED."isVerified",
               "version" = "UserTotpAuth"."version" + 1, "updatedAt" = now()"#,
        )
        .bind(id)
        .bind(user)
        .bind(&authenticator.name)
        .bind(&authenticator.secret)
        .bind(&authenticator.otp_url)
        .bind(authenticator.is_verified)
        .bind(SYSTEM_ACTOR)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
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
        let count: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "UserTwoFactorBackupCode" WHERE "userId" = $1
               AND "usedAt" IS NULL AND "deletedAt" IS NULL"#,
        )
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
        let Some(user) = id_of(user_id) else {
            return Ok(false);
        };
        // `UserTwoFactorBackupCodeService.consumeCode`'s statement.
        let done = sqlx::query(
            r#"UPDATE "UserTwoFactorBackupCode" SET "usedAt" = $1,
               "updatedAt" = CURRENT_TIMESTAMP WHERE "userId" = $2 AND "codeHash" = $3
               AND "usedAt" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(Utc::now())
        .bind(user)
        .bind(code_hash)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(done.rows_affected() > 0)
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
        let project_id: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = true,
               "invitationAcceptedAt" = now(), "userId" = $2, "updatedAt" = now(),
               "version" = "version" + 1 WHERE "_id" = $1 AND "deletedAt" IS NULL
               RETURNING "projectId""#,
        )
        .bind(id)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        if let Some(project) = project_id {
            self.milestones()
                .note_second_member_joined_in_background(project.to_string());
            if let Err(err) =
                crate::default_notification_settings::seed_default_notification_settings_for_user(
                    &self.pool, project, user,
                )
                .await
            {
                tracing::warn!(%err, %project, %user, "Failed to seed default notification settings after accepting invitation");
            }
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

    async fn manages_sign_in_with_sso(&self, project_id: &str) -> Result<bool, AuthError> {
        let Some(project) = id_of(project_id) else {
            return Ok(false);
        };
        let manages: Option<bool> = sqlx::query_scalar(
            r#"SELECT COALESCE("manageSignInWithSso", false) AND COALESCE("requireSsoForLogin", false)
               FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(manages.unwrap_or(false))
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

    async fn accept_project_invitations_for_user(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, AuthError> {
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(0);
        };
        let done = sqlx::query(
            r#"UPDATE "TeamMember"
               SET "hasAcceptedInvitation" = true,
                   "invitationAcceptedAt" = now(),
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "userId" = $1 AND "projectId" = $2
                 AND "hasAcceptedInvitation" = false AND "deletedAt" IS NULL"#,
        )
        .bind(user)
        .bind(project)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        if done.rows_affected() > 0 {
            self.milestones()
                .note_second_member_joined_in_background(project.to_string());
            if let Err(err) =
                crate::default_notification_settings::seed_default_notification_settings_for_user(
                    &self.pool, project, user,
                )
                .await
            {
                tracing::warn!(%err, %project, %user, "Failed to seed default notification settings after accepting project invitations");
            }
        }
        Ok(usize::try_from(done.rows_affected()).unwrap_or(0))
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
        let Some(token) = id_of(token) else {
            return Ok(false);
        };
        let done = sqlx::query(r#"DELETE FROM "EmailVerificationToken" WHERE "token" = $1"#)
            .bind(token)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    async fn discover_project_providers(
        &self,
        protocol: DiscoveredProtocol,
        domain: &str,
    ) -> Result<Vec<DiscoveredProvider>, AuthError> {
        let verified = sqlx::query(
            r#"SELECT "_id", "projectId" FROM "Domain"
               WHERE LOWER("domain") = $1 AND "isVerified" = true AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC LIMIT $2"#,
        )
        .bind(domain)
        .bind(i64::from(LIMIT_PER_PROJECT))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        // Each project once, where its oldest verified row of the domain is.
        let mut projects: Vec<(Uuid, Vec<Uuid>)> = Vec::new();
        for row in &verified {
            let id: Uuid = row.try_get("_id").map_err(failed)?;
            let project: Uuid = row.try_get("projectId").map_err(failed)?;
            match projects.iter_mut().find(|(seen, _)| *seen == project) {
                Some((_, domains)) => domains.push(id),
                None => projects.push((project, vec![id])),
            }
        }
        let (table, join, column) = match protocol {
            DiscoveredProtocol::Saml => ("ProjectSSO", "ProjectSsoDomain", "projectSsoId"),
            DiscoveredProtocol::Oidc => ("ProjectOIDC", "ProjectOidcDomain", "projectOidcId"),
        };
        let sql = format!(
            r#"SELECT p."_id", p."projectId", p."name", p."description",
               o."name" AS "projectName"
               FROM "{table}" p
               LEFT JOIN "Project" o ON o."_id" = p."projectId" AND o."deletedAt" IS NULL
               WHERE p."projectId" = $1 AND p."isEnabled" = true AND p."deletedAt" IS NULL
               AND p."_id" IN (SELECT j."{column}" FROM "{join}" j WHERE j."domainId" = ANY($2))
               ORDER BY p."createdAt" ASC, p."_id" ASC LIMIT $3"#
        );
        let mut found = Vec::new();
        for (project, domains) in projects {
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(project)
                .bind(&domains)
                .bind(i64::from(LIMIT_PER_PROJECT))
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
            for row in rows {
                let id: Uuid = row.try_get("_id").map_err(failed)?;
                let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
                found.push(DiscoveredProvider {
                    id: id.to_string(),
                    project_id: project_id.to_string(),
                    project_name: row.try_get("projectName").map_err(failed)?,
                    name: row.try_get("name").map_err(failed)?,
                    description: row.try_get("description").map_err(failed)?,
                });
            }
        }
        Ok(found)
    }

    async fn has_enabled_project_sso_providers(&self) -> Result<bool, AuthError> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "ProjectSSO"
                 WHERE "isEnabled" = true AND "deletedAt" IS NULL)
               OR EXISTS (SELECT 1 FROM "ProjectOIDC"
                 WHERE "isEnabled" = true AND "deletedAt" IS NULL)"#,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(failed)
    }

    async fn find_project_name(&self, project_id: &str) -> Result<Option<String>, AuthError> {
        // A malformed id is bound as NULL, which names no project.
        sqlx::query_scalar(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(project_id))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)
    }

    async fn find_project_sign_in_rule(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectSignInRule>, AuthError> {
        let Some(project) = id_of(project_id) else {
            return Ok(None);
        };
        let required: Option<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "requireSsoWithSsoProviderId" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(required.map(|required| ProjectSignInRule {
            required_provider_id: required.map(|id| id.to_string()),
        }))
    }

    async fn list_global_providers_kept_to_attached_projects(
        &self,
    ) -> Result<HashSet<String>, AuthError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "GlobalSSO" WHERE "isEnabled" = true
                 AND "restrictToAttachedProjects" = true AND "deletedAt" IS NULL
               UNION SELECT "_id" FROM "GlobalOIDC" WHERE "isEnabled" = true
                 AND "restrictToAttachedProjects" = true AND "deletedAt" IS NULL"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(ids.into_iter().map(|id| id.to_string()).collect())
    }

    async fn list_global_saml_providers(&self) -> Result<Vec<SamlProviderConfig>, AuthError> {
        self.saml_providers(&[&SAML_TABLES[1]], r#""isEnabled" = true"#, None)
            .await
    }

    async fn list_global_oidc_providers(&self) -> Result<Vec<OidcProviderConfig>, AuthError> {
        self.oidc_providers(&[&OIDC_TABLES[1]], r#""isEnabled" = true"#, None)
            .await
    }

    async fn list_scoped_saml_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<SamlProviderConfig>, AuthError> {
        let Some(owner) = owned_by(owner_id) else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        for table in scoped(&SAML_TABLES) {
            let condition = format!(
                r#""isEnabled" = true AND "{}" = $1"#,
                table.owner.unwrap_or("_id")
            );
            found.extend(
                self.saml_providers(&[table], &condition, Some(owner))
                    .await?,
            );
        }
        Ok(found)
    }

    async fn list_scoped_oidc_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<OidcProviderConfig>, AuthError> {
        let Some(owner) = owned_by(owner_id) else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        for table in scoped(&OIDC_TABLES) {
            let condition = format!(
                r#""isEnabled" = true AND "{}" = $1"#,
                table.owner.unwrap_or("_id")
            );
            found.extend(
                self.oidc_providers(&[table], &condition, Some(owner))
                    .await?,
            );
        }
        Ok(found)
    }

    async fn find_saml_provider(&self, id: &str) -> Result<Option<SamlProviderConfig>, AuthError> {
        let Some(id) = id_of(id) else {
            return Ok(None);
        };
        let tables: Vec<&ProviderTable> = SAML_TABLES.iter().collect();
        Ok(self
            .saml_providers(&tables, r#""_id" = $1"#, Some(id))
            .await?
            .into_iter()
            .next())
    }

    async fn find_oidc_provider(&self, id: &str) -> Result<Option<OidcProviderConfig>, AuthError> {
        let Some(id) = id_of(id) else {
            return Ok(None);
        };
        let tables: Vec<&ProviderTable> = OIDC_TABLES.iter().collect();
        Ok(self
            .oidc_providers(&tables, r#""_id" = $1"#, Some(id))
            .await?
            .into_iter()
            .next())
    }

    async fn find_oidc_name_claim(&self, id: &str) -> Result<Option<String>, AuthError> {
        let Some(provider_id) = id_of(id) else {
            return Ok(None);
        };
        for table in &OIDC_TABLES {
            let sql = format!(
                r#"SELECT "nameClaimName" FROM "{}" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
                table.table
            );
            if let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(provider_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed)?
            {
                let claim: Option<String> = row.try_get("nameClaimName").map_err(failed)?;
                return Ok(claim
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()));
            }
        }
        Ok(None)
    }

    async fn get_project_sso_binding(
        &self,
        provider_id: &str,
        user_id: &str,
    ) -> Result<Option<String>, AuthError> {
        let (Some(provider), Some(user)) = (id_of(provider_id), id_of(user_id)) else {
            return Ok(None);
        };
        sqlx::query_scalar(
            r#"SELECT "objectId" FROM "UserProjectSsoIdentity" WHERE "projectSsoId" = $1
               AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(provider)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)
    }

    async fn bind_project_sso_identity(
        &self,
        provider_id: &str,
        user_id: &str,
        object_id: &str,
    ) -> Result<bool, AuthError> {
        let (Some(provider), Some(user)) = (id_of(provider_id), id_of(user_id)) else {
            return Ok(false);
        };
        // The first object ID a provider names for an account is the one it
        // stays bound to (`ProjectSsoIdentityBinding`): kept unless a binding
        // is there, then compared with it.
        sqlx::query(
            r#"INSERT INTO "UserProjectSsoIdentity" ("_id", "userId", "projectId",
               "projectSsoId", "objectId", "version", "createdByActorType", "createdAt",
               "updatedAt")
               SELECT $1, $2, p."projectId", p."_id", $4, 1, $5, now(), now()
               FROM "ProjectSSO" p WHERE p."_id" = $3
               ON CONFLICT DO NOTHING"#,
        )
        .bind(Uuid::new_v4())
        .bind(user)
        .bind(provider)
        .bind(object_id)
        .bind(SYSTEM_ACTOR)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(self
            .get_project_sso_binding(provider_id, user_id)
            .await?
            .is_none_or(|bound| bound == object_id))
    }

    async fn has_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, AuthError> {
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(false);
        };
        let count: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "UserProjectSsoConsent" WHERE "projectId" = $1
               AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        Ok(count > 0)
    }

    async fn grant_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<(), AuthError> {
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(());
        };
        sqlx::query(
            r#"INSERT INTO "UserProjectSsoConsent" ("_id", "userId", "projectId", "version",
               "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 1, $4, now(), now()) ON CONFLICT DO NOTHING"#,
        )
        .bind(Uuid::new_v4())
        .bind(user)
        .bind(project)
        .bind(SYSTEM_ACTOR)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn valid_project_teams(&self, project_id: &str) -> Result<HashSet<String>, AuthError> {
        let Some(project) = id_of(project_id) else {
            return Ok(HashSet::new());
        };
        let teams: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Team" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(teams.into_iter().map(|team| team.to_string()).collect())
    }

    async fn add_user_to_project_teams(
        &self,
        project_id: &str,
        user_id: &str,
        team_ids: &[String],
    ) -> Result<SsoTeamMembershipOutcome, AuthError> {
        let valid = self.valid_project_teams(project_id).await?;
        let teams = filter_project_teams(team_ids, &valid);
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(SsoTeamMembershipOutcome::NoTeams);
        };
        if teams.is_empty() {
            return Ok(SsoTeamMembershipOutcome::NoTeams);
        }
        if !self
            .user_projects(user_id)
            .await?
            .contains(&project.to_string())
        {
            // The project's seats (`seatLimit`), counted by its people.
            let room = sqlx::query(
                r#"SELECT p."seatLimit", (SELECT count(DISTINCT m."userId") FROM "TeamMember" m
                   WHERE m."projectId" = p."_id" AND m."deletedAt" IS NULL) AS "people"
                   FROM "Project" p WHERE p."_id" = $1"#,
            )
            .bind(project)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
            if let Some(row) = room {
                let limit: Option<i32> = row.try_get("seatLimit").map_err(failed)?;
                let people: i64 = row.try_get("people").map_err(failed)?;
                if limit
                    .filter(|&l| l > 0)
                    .is_some_and(|limit| people >= i64::from(limit))
                {
                    return Ok(SsoTeamMembershipOutcome::NoRoom);
                }
            }
        }
        for team in teams.iter().filter_map(|team| id_of(team)) {
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId",
                   "hasAcceptedInvitation", "invitationAcceptedAt", "version",
                   "createdByActorType", "createdAt", "updatedAt")
                   SELECT $1, $2, $3, $4, true, now(), 1, $5, now(), now()
                   WHERE NOT EXISTS (SELECT 1 FROM "TeamMember" WHERE "teamId" = $2
                   AND "userId" = $4 AND "deletedAt" IS NULL)"#,
            )
            .bind(Uuid::new_v4())
            .bind(team)
            .bind(project)
            .bind(user)
            .bind(SYSTEM_ACTOR)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        }
        self.milestones()
            .note_second_member_joined_in_background(project.to_string());
        if let Err(err) =
            crate::default_notification_settings::seed_default_notification_settings_for_user(
                &self.pool, project, user,
            )
            .await
        {
            tracing::warn!(%err, %project, %user, "Failed to seed default notification settings after SSO team join");
        }
        Ok(SsoTeamMembershipOutcome::Added)
    }

    async fn on_email_verified(&self, user_id: &str) -> Result<(), AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(());
        };
        if let Err(err) = crate::default_notification_settings::seed_default_notification_settings_for_user_all_projects(
            &self.pool,
            user,
        )
        .await
        {
            tracing::warn!(%err, %user, "Failed to seed default notification settings after email verification");
        }
        Ok(())
    }

    async fn user_projects(&self, user_id: &str) -> Result<HashSet<String>, AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(HashSet::new());
        };
        let projects: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "projectId" FROM "TeamMember" WHERE "userId" = $1
               AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
        )
        .bind(user)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(projects
            .into_iter()
            .map(|project| project.to_string())
            .collect())
    }

    /// The projects' rule in one read (`SsoManagedSignIn.readProjects`): every
    /// membership counts, an invitation not accepted yet included, and a
    /// project that no longer exists counts for nothing.
    async fn is_user_managed_by_sso(&self, user: &UserRecord) -> Result<bool, AuthError> {
        if user.is_master_admin {
            return Ok(false);
        }
        if self.get_global_settings().await?.is_sso_required {
            return Ok(true);
        }
        let Some(user) = id_of(&user.id) else {
            return Ok(false);
        };
        sqlx::query_scalar(
            r#"SELECT COALESCE(bool_and(COALESCE(p."requireSsoForLogin", false)
                   AND COALESCE(p."manageSignInWithSso", false)), false)
               FROM "TeamMember" m INNER JOIN "Project" p ON p."_id" = m."projectId"
               WHERE m."userId" = $1 AND m."deletedAt" IS NULL AND p."deletedAt" IS NULL"#,
        )
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)
    }

    async fn has_any_membership(&self, user_id: &str) -> Result<bool, AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(false);
        };
        sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "TeamMember" WHERE "userId" = $1 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)
    }

    async fn has_any_project_membership(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, AuthError> {
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(false);
        };
        sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "TeamMember"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project)
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)
    }

    async fn accept_pending_project_invitations(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, AuthError> {
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(0);
        };
        let res = sqlx::query(
            r#"UPDATE "TeamMember"
               SET "hasAcceptedInvitation" = true,
                   "invitationAcceptedAt" = NOW(),
                   "updatedAt" = NOW()
               WHERE "projectId" = $1
                 AND "userId" = $2
                 AND COALESCE("hasAcceptedInvitation", false) = false
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        let accepted = usize::try_from(res.rows_affected()).unwrap_or(0);
        if accepted > 0 {
            self.milestones()
                .note_second_member_joined_in_background(project.to_string());
            if let Err(err) =
                crate::default_notification_settings::seed_default_notification_settings_for_user(
                    &self.pool, project, user,
                )
                .await
            {
                tracing::warn!(%err, %project, %user, "Failed to seed default notification settings after SSO invitation accept");
            }
        }
        Ok(accepted)
    }

    async fn find_reseller(&self, reseller_id: &str) -> Result<Option<ResellerRecord>, AuthError> {
        let row = sqlx::query(
            r#"SELECT "resellerId", "username", "password" FROM "Reseller"
               WHERE "resellerId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(reseller_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let read = |row: &PgRow| -> Result<ResellerRecord, sqlx::Error> {
            Ok(ResellerRecord {
                id: row.try_get("resellerId")?,
                username: row.try_get("username")?,
                password: row.try_get("password")?,
            })
        };
        row.as_ref().map(read).transpose().map_err(failed)
    }

    async fn find_private_resource(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceConfig>, AuthError> {
        Ok(self
            .find_private_resource_details(kind, resource_id)
            .await?
            .filter(|details| !details.is_archived)
            .map(|details| details.config))
    }

    async fn find_private_resource_details(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceDetails>, AuthError> {
        let Some(id) = id_of(resource_id) else {
            return Ok(None);
        };
        let sql = match kind {
            PrivateResourceKind::StatusPage => {
                r#"SELECT sp."projectId",
                          NOT sp."isPublicStatusPage" AS "requireSignIn",
                          sp."requireSsoForLogin",
                          sp."enableMagicLinkLogin",
                          COALESCE(NULLIF(sp."pageTitle", ''), sp."name") AS "name",
                          sp."isArchived",
                          (sp."enableMasterPassword" AND NULLIF(sp."masterPassword", '') IS NOT NULL) AS "hasMasterPassword",
                          (NOT sp."isArchived" AND f."_id" IS NOT NULL) AS "isLogoServed",
                          sp."smtpConfigId",
                          NULL::uuid AS "shareKey",
                          NULL::text AS "ipWhitelist"
                   FROM "StatusPage" sp
                   LEFT JOIN "File" f
                     ON f."_id" = sp."logoFileId"
                    AND f."projectId" = sp."projectId"
                    AND f."deletedAt" IS NULL
                   WHERE sp."_id" = $1 AND sp."deletedAt" IS NULL"#
            }
            PrivateResourceKind::Dashboard => {
                r#"SELECT "projectId",
                          "requireSignIn",
                          "requireSsoForLogin",
                          false AS "enableMagicLinkLogin",
                          COALESCE(NULLIF("pageTitle", ''), "name") AS "name",
                          -- Its public link answers nobody then.
                          ("isArchived" OR NOT "isPublicDashboard" OR EXISTS (
                              SELECT 1 FROM "Project" p
                              WHERE p."_id" = d."projectId" AND p."isBlocked"
                          )) AS "isArchived",
                          -- One that asks for a sign-in never takes the password instead.
                          false AS "hasMasterPassword",
                          false AS "isLogoServed",
                          NULL::uuid AS "smtpConfigId",
                          NULL::uuid AS "shareKey",
                          "ipWhitelist"
                   FROM "Dashboard" d
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
            PrivateResourceKind::Form => {
                r#"SELECT "projectId",
                          "requireSignIn",
                          "requireSsoForLogin",
                          false AS "enableMagicLinkLogin",
                          "name",
                          NOT "isEnabled" AS "isArchived",
                          false AS "hasMasterPassword",
                          false AS "isLogoServed",
                          NULL::uuid AS "smtpConfigId",
                          "shareKey",
                          "ipWhitelist"
                   FROM "Form"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
        };
        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?
        else {
            return Ok(None);
        };
        let project: Uuid = row.try_get("projectId").map_err(failed)?;
        let read = || -> Result<
            (
                bool,
                bool,
                bool,
                String,
                bool,
                bool,
                bool,
                Option<String>,
                Option<Uuid>,
            ),
            sqlx::Error,
        > {
            Ok((
                flag(&row, "requireSignIn")?,
                flag(&row, "requireSsoForLogin")?,
                flag(&row, "enableMagicLinkLogin")?,
                text(&row, "name")?,
                flag(&row, "isArchived")?,
                flag(&row, "hasMasterPassword")?,
                flag(&row, "isLogoServed")?,
                uuid_text(&row, "smtpConfigId")?,
                row.try_get("shareKey")?,
            ))
        };
        let (
            require_sign_in,
            sso_only,
            magic_links,
            name,
            is_archived,
            has_master_password,
            is_logo_served,
            smtp_config_id,
            share_key,
        ) = read().map_err(failed)?;
        let public_url = match kind {
            PrivateResourceKind::StatusPage => {
                self.public_address(
                    "StatusPageDomain",
                    "statusPageId",
                    id,
                    &format!("/status-page/{id}"),
                )
                .await?
            }
            PrivateResourceKind::Dashboard => {
                self.public_address(
                    "DashboardDomain",
                    "dashboardId",
                    id,
                    &format!("/public-dashboard/{id}"),
                )
                .await?
            }
            PrivateResourceKind::Form => {
                let share_key = share_key.map(|key| key.to_string()).unwrap_or_default();
                self.public_address(
                    "FormDomain",
                    "formId",
                    id,
                    &format!("/accounts/form/{share_key}"),
                )
                .await?
            }
        };
        let logo_url = is_logo_served.then(|| {
            format!(
                "{}{}/status-page-api/logo/{id}",
                self.protocol.as_prefix(),
                self.host
            )
        });
        Ok(Some(PrivateResourceDetails {
            config: PrivateResourceConfig {
                kind,
                resource_id: id.to_string(),
                project_id: project.to_string(),
                require_sign_in,
                allow_password_sign_in: !sso_only,
                allow_magic_link_sign_in: magic_links,
                public_url,
                name,
            },
            is_archived,
            has_master_password,
            ip_allowlist: row
                .try_get::<Option<String>, _>("ipWhitelist")
                .map_err(failed)?
                .unwrap_or_default()
                .lines()
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(ToString::to_string)
                .collect(),
            logo_url,
            smtp_config_id,
        }))
    }

    async fn find_private_user_by_email(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        email: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let Some(resource) = id_of(resource_id) else {
            return Ok(None);
        };
        let tables = private_tables(kind);
        let sql = format!(
            r#"SELECT {} FROM "{}" WHERE "{}" = $1 AND "email" = $2 AND "deletedAt" IS NULL"#,
            tables.user_columns(),
            tables.users,
            tables.owner
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(resource)
            .bind(email.trim().to_ascii_lowercase())
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.map(|row| private_user_of(kind, &row))
            .transpose()
            .map_err(failed)
    }

    async fn find_private_user_by_id(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(None);
        };
        let tables = private_tables(kind);
        let sql = format!(
            r#"SELECT {} FROM "{}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            tables.user_columns(),
            tables.users
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.map(|row| private_user_of(kind, &row))
            .transpose()
            .map_err(failed)
    }

    async fn find_private_user_by_reset_token(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let Some(resource) = id_of(resource_id) else {
            return Ok(None);
        };
        let tables = private_tables(kind);
        let sql = format!(
            r#"SELECT {} FROM "{}" WHERE "{}" = $1 AND "resetPasswordToken" = $2
               AND "deletedAt" IS NULL"#,
            tables.user_columns(),
            tables.users,
            tables.owner
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(resource)
            .bind(token_hash)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.map(|row| private_user_of(kind, &row))
            .transpose()
            .map_err(failed)
    }

    async fn consume_private_user_magic_link(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let tables = private_tables(kind);
        let Some(resource) = id_of(resource_id).filter(|_| tables.has_magic_links) else {
            return Ok(None);
        };
        let sql = format!(
            r#"UPDATE "{}" SET "magicLinkToken" = NULL, "magicLinkExpires" = NULL,
               "updatedAt" = now(), "version" = "version" + 1
               WHERE "{}" = $1 AND "magicLinkToken" = $2 AND "magicLinkExpires" > $3
               AND "deletedAt" IS NULL RETURNING {}"#,
            tables.users,
            tables.owner,
            tables.user_columns()
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(resource)
            .bind(token_hash)
            .bind(now)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.map(|row| private_user_of(kind, &row))
            .transpose()
            .map_err(failed)
    }

    async fn upsert_private_user(
        &self,
        mut user: PrivateUserRecord,
    ) -> Result<PrivateUserRecord, AuthError> {
        user.email = user.email.trim().to_ascii_lowercase();
        let (Some(id), Some(resource)) = (id_of(&user.id), id_of(&user.resource_id)) else {
            return Err(AuthError::BadData(
                "A private user's IDs must be UUIDs.".to_string(),
            ));
        };
        let tables = private_tables(user.kind);
        // A dashboard's or a form's user says whether it has a password
        // (`hasPassword`); a status page's keeps its sign-in links.
        let (extra_columns, extra_values, extra_updates) = if tables.has_magic_links {
            (
                r#", "magicLinkToken", "magicLinkExpires""#,
                ", $8, $9",
                r#", "magicLinkToken" = EXCLUDED."magicLinkToken",
                   "magicLinkExpires" = EXCLUDED."magicLinkExpires""#,
            )
        } else {
            (
                r#", "hasPassword""#,
                ", $10",
                r#", "hasPassword" = EXCLUDED."hasPassword""#,
            )
        };
        let sql = format!(
            r#"INSERT INTO "{users}" ("_id", "projectId", "{owner}", "email", "password",
               "passwordSalt", "resetPasswordToken", "resetPasswordExpires"{extra_columns},
               "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, r."projectId", r."_id", $3, $4, $5, $6, $7{extra_values}, 1, $11,
               now(), now() FROM "{resource}" r WHERE r."_id" = $2
               ON CONFLICT ("_id") DO UPDATE SET "email" = EXCLUDED."email",
               "password" = EXCLUDED."password", "passwordSalt" = EXCLUDED."passwordSalt",
               "resetPasswordToken" = EXCLUDED."resetPasswordToken",
               "resetPasswordExpires" = EXCLUDED."resetPasswordExpires"{extra_updates},
               "version" = "{users}"."version" + 1, "updatedAt" = now()
               RETURNING "projectId""#,
            users = tables.users,
            owner = tables.owner,
            resource = tables.resource,
        );
        let done = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(resource)
            .bind(&user.email)
            .bind(nonempty(&user.password_hash))
            .bind(&user.password_salt)
            .bind(&user.reset_password_token)
            .bind(user.reset_password_expires_at)
            .bind(&user.magic_link_token)
            .bind(user.magic_link_expires_at)
            .bind(!user.password_hash.is_empty())
            .bind(SYSTEM_ACTOR)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        let Some(project) = done else {
            return Err(AuthError::NotFound("Resource not found.".to_string()));
        };
        let project: Uuid = project.try_get("projectId").map_err(failed)?;
        Ok(PrivateUserRecord {
            project_id: project.to_string(),
            ..user
        })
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
        // The statement `updateColumnsByIdWithoutHooks` builds for it.
        let sql = format!(
            r#"UPDATE "{users}" SET "password" = $1, "passwordSalt" = $2
               WHERE "_id" = $3::uuid AND "password" IS NOT DISTINCT FROM $4
               AND "passwordSalt" IS NOT DISTINCT FROM $5"#,
            users = private_tables(kind).users,
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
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
        let (Some(resource), Some(user)) = (id_of(resource_id), id_of(user_id)) else {
            return Err(AuthError::BadData(
                "A private session's IDs must be UUIDs.".to_string(),
            ));
        };
        let (sso_uuid, oidc_uuid) = match sso_binding.as_ref() {
            Some(PrivateSsoBinding {
                method: PrivateSsoMethod::Saml,
                provider_id,
            }) => (id_of(provider_id), None),
            Some(PrivateSsoBinding {
                method: PrivateSsoMethod::Oidc,
                provider_id,
            }) => (None, id_of(provider_id)),
            None => (None, None),
        };
        let tables = private_tables(kind);
        let refresh_token = Uuid::new_v4().to_string();
        // A new session lives its 30 days, or until its page's "Sign readers out after" if
        // that comes first (Node's `getRefreshTokenExpiryForPage`).
        let now = Utc::now();
        let mut expires_at = now + ChronoDuration::days(SESSION_IDLE_DAYS);
        if let Some(ends_at) = self.private_session_ends_at(kind, resource_id, now).await? {
            expires_at = expires_at.min(ends_at);
        }
        let sql = format!(
            r#"INSERT INTO "{sessions}" ("_id", "projectId", "{owner}", "{session_user}",
               "refreshToken", "refreshTokenExpiresAt", "lastActiveAt", "isRevoked",
               "{sso_col}", "{oidc_col}", "version",
               "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, r."projectId", r."_id", $3, $4, LEAST($5, now() + {length}), now(), false,
                      $7, $8, 1, $6, now(), now()
               FROM "{resource}" r WHERE r."_id" = $2
               RETURNING "_id", "{owner}" AS "resourceId", "{session_user}" AS "userId",
               "createdAt", "refreshTokenExpiresAt", "isRevoked",
               "{sso_col}" AS "ssoId", "{oidc_col}" AS "oidcId""#,
            sessions = tables.sessions,
            owner = tables.owner,
            session_user = tables.session_user,
            sso_col = tables.sso_col,
            oidc_col = tables.oidc_col,
            resource = tables.resource,
            length = tables.session_length_sql("r"),
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(Uuid::new_v4())
            .bind(resource)
            .bind(user)
            .bind(self.hash(&refresh_token))
            .bind(expires_at)
            .bind(SYSTEM_ACTOR)
            .bind(sso_uuid)
            .bind(oidc_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?
            .ok_or_else(|| AuthError::NotFound("Resource not found.".to_string()))?;
        let session = private_session_of(kind, &row, refresh_token).map_err(failed)?;
        if let (PrivateResourceKind::StatusPage, Some(id)) = (kind, id_of(&session.id)) {
            self.record_sign_in(SessionKind::StatusPageReader, id).await;
        }
        Ok(session)
    }

    async fn find_live_private_session(
        &self,
        kind: PrivateResourceKind,
        refresh_token: &str,
    ) -> Result<Option<PrivateSessionRecord>, AuthError> {
        // A login code Node's sign-in left is not a session to renew
        // (`isLoginCodeSession`).
        let tables = private_tables(kind);
        let sql = format!(
            r#"SELECT "_id", "{owner}" AS "resourceId", "{session_user}" AS "userId",
               "createdAt", "refreshTokenExpiresAt", "isRevoked",
               "{sso_col}" AS "ssoId", "{oidc_col}" AS "oidcId"
               FROM "{sessions}"
               WHERE "refreshToken" = $1 AND "isRevoked" = false AND "deletedAt" IS NULL
               AND ("additionalInfo" ->> '{login_code_key}') IS DISTINCT FROM 'login-code'
               LIMIT 1"#,
            sessions = tables.sessions,
            owner = tables.owner,
            session_user = tables.session_user,
            sso_col = tables.sso_col,
            oidc_col = tables.oidc_col,
            login_code_key = tables.login_code_key,
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.hash(refresh_token))
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        let Some(session) = row
            .map(|row| private_session_of(kind, &row, refresh_token.to_string()))
            .transpose()
            .map_err(failed)?
        else {
            return Ok(None);
        };
        if !self.is_pg_private_session_sso_valid(kind, &session).await? {
            self.end_private_session(
                kind,
                &session.id,
                "SSO provider disabled, ended, or SSO required",
            )
            .await?;
            return Ok(None);
        }
        Ok(Some(session))
    }

    async fn renew_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
    ) -> Result<Option<PrivateSessionRecord>, AuthError> {
        let tables = private_tables(kind);
        let check_sql = format!(
            r#"SELECT "_id", "{owner}" AS "resourceId", "{session_user}" AS "userId",
               "createdAt", "refreshTokenExpiresAt", "isRevoked",
               "{sso_col}" AS "ssoId", "{oidc_col}" AS "oidcId"
               FROM "{sessions}"
               WHERE "_id" = $1::uuid AND "isRevoked" = false AND "deletedAt" IS NULL
               LIMIT 1"#,
            sessions = tables.sessions,
            owner = tables.owner,
            session_user = tables.session_user,
            sso_col = tables.sso_col,
            oidc_col = tables.oidc_col,
        );
        let existing_row = sqlx::query(sqlx::AssertSqlSafe(check_sql.as_str()))
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        let Some(existing) = existing_row
            .map(|r| private_session_of(kind, &r, String::new()))
            .transpose()
            .map_err(failed)?
        else {
            return Ok(None);
        };
        if !self
            .is_pg_private_session_sso_valid(kind, &existing)
            .await?
        {
            self.end_private_session(
                kind,
                &existing.id,
                "SSO provider disabled, ended, or SSO required",
            )
            .await?;
            return Ok(None);
        }
        // A status page's "Sign readers out after" counts from the sign-in: a session past it
        // ends here rather than renew, and one within it is renewed no further than its end
        // (Node's `doesSignInStillCount` and `capRefreshTokenExpiry`).
        let mut expires_at = Utc::now() + ChronoDuration::days(SESSION_IDLE_DAYS);
        let ends_at = self
            .private_session_ends_at(kind, &existing.resource_id, existing.created_at)
            .await?;
        if let Some(ends_at) = ends_at {
            if ends_at <= Utc::now() {
                self.end_private_session(kind, &existing.id, SIGN_IN_NO_LONGER_ACCEPTED_REASON)
                    .await?;
                return Ok(None);
            }
            expires_at = expires_at.min(ends_at);
        }

        let renewed = Uuid::new_v4().to_string();
        let sql = format!(
            r#"UPDATE "{sessions}" s SET "refreshToken" = $1,
               "refreshTokenExpiresAt" = LEAST($2, s."createdAt" + (
                   SELECT {length} FROM "{resource}" r WHERE r."_id" = s."{owner}"
               )),
               "lastActiveAt" = now(), "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $3::uuid AND "isRevoked" = false AND "deletedAt" IS NULL
               RETURNING "_id", "{owner}" AS "resourceId", "{session_user}" AS "userId",
               "createdAt", "refreshTokenExpiresAt", "isRevoked",
               "{sso_col}" AS "ssoId", "{oidc_col}" AS "oidcId""#,
            sessions = tables.sessions,
            owner = tables.owner,
            session_user = tables.session_user,
            sso_col = tables.sso_col,
            oidc_col = tables.oidc_col,
            resource = tables.resource,
            length = tables.session_length_sql("r"),
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.hash(&renewed))
            .bind(expires_at)
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.map(|row| private_session_of(kind, &row, renewed))
            .transpose()
            .map_err(failed)
    }

    async fn end_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        reason: &str,
    ) -> Result<(), AuthError> {
        let sql = format!(
            r#"UPDATE "{}" SET "isRevoked" = true, "revokedAt" = now(), "revokedReason" = $2,
               "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1::uuid AND "isRevoked" = false AND "deletedAt" IS NULL
               RETURNING "_id""#,
            private_tables(kind).sessions
        );
        let ended: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(session_id)
            .bind(reason)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        self.record_readers_ended(kind, &ended).await;
        Ok(())
    }

    async fn revoke_all_private_sessions(
        &self,
        kind: PrivateResourceKind,
        private_user_id: &str,
        reason: &str,
    ) -> Result<usize, AuthError> {
        let Some(user) = id_of(private_user_id) else {
            return Ok(0);
        };
        let tables = private_tables(kind);
        let sql = format!(
            r#"UPDATE "{sessions}"
               SET "isRevoked" = true, "revokedAt" = now(), "revokedReason" = $2,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "{session_user}" = $1 AND "isRevoked" = false AND "deletedAt" IS NULL
               RETURNING "_id""#,
            sessions = tables.sessions,
            session_user = tables.session_user,
        );
        let ended: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(user)
            .bind(reason)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        self.record_readers_ended(kind, &ended).await;
        Ok(ended.len())
    }

    async fn revoke_private_session(&self, session_id: &str) -> Result<bool, AuthError> {
        let Some(id) = id_of(session_id) else {
            return Ok(false);
        };
        let mut revoked = false;
        for kind in PRIVATE_KINDS {
            let sql = format!(
                r#"UPDATE "{}" SET "isRevoked" = true, "revokedAt" = now(),
                   "revokedReason" = $2, "updatedAt" = now(), "version" = "version" + 1
                   WHERE "_id" = $1 AND "isRevoked" = false AND "deletedAt" IS NULL
                   RETURNING "_id""#,
                private_tables(kind).sessions
            );
            let ended: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id)
                .bind(READER_SIGNED_OUT)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
            self.record_readers_ended(kind, &ended).await;
            revoked |= !ended.is_empty();
        }
        Ok(revoked)
    }
}

#[cfg(feature = "testing")]
#[path = "pg_store_testing.rs"]
pub mod testing;
