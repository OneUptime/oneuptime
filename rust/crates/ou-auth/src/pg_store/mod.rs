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

mod consents_from_before;
mod helpers;
mod identity_store;
mod second_steps;
mod sso_consent;
mod sso_private;

use helpers::*;

use crate::account_links::hash_link_token;
use crate::attribution::SignUpAttribution;
use crate::crypto_tokens::{successor_of_refresh_token, REPLACED_REFRESH_TOKEN_HOURS};
use crate::first_admin::FIRST_ACCOUNT_LOCK_SQL;
use crate::identity_provider_sign_out::OidcSessionSignIn;
use crate::passkeys::StoredWebAuthnCredential;
use crate::request_origin::{
    build_session_additional_info, read_sign_in_again_reauthenticated_at, session_sign_in_info,
    truncate_short_text, RequestDeviceInfo, SignedInFrom, SHORT_TEXT_LIMIT,
};
use crate::saml::{
    filter_project_teams, GlobalSsoAttachment, SamlNameId, SamlSigningKey,
    SsoTeamMembershipOutcome, SAML_SIGNING_CERTIFICATE_COMMON_NAME,
    UNUSABLE_SAML_SIGNING_KEY_MESSAGE,
};
use crate::server_sending::{
    can_send_email_publicly as eval_can_send_email_publicly,
    is_email_known_not_set_up as eval_is_email_known_not_set_up, ServerEmailConfig,
};
use crate::session_audit::{SessionAudit, SessionKind};
use crate::store::{
    password_changed_meanwhile, ConfirmedEmailChange, CreatePrivateSessionInput,
    CreateSessionInput, DiscoveredProtocol, DiscoveredProvider, EmailVerificationTokenRecord,
    GlobalAuthSettings, IdentityStore, InvitationRecord, ListedProvider, OidcProviderConfig,
    PrivateResourceConfig, PrivateResourceDetails, PrivateResourceKind, PrivateSessionClient,
    PrivateSessionRecord, PrivateSsoBinding, PrivateSsoMethod, PrivateUserLink, PrivateUserRecord,
    ProjectSignInRule, ResellerRecord, SamlProviderConfig, SamlSessionSignIn, SessionRenewal,
    SignUpInvitationDetails, SignUpProfile, StoredPassword, TotpAuthenticatorRecord, UserRecord,
    UserSessionRecord, UserSsoProject,
};
use crate::{AuthConfig, AuthError, HttpProtocol};
use async_trait::async_trait;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_billing::SubscriptionPlans;
use ou_config::EnvSource;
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

/// Why a session ended, as Node keeps it (`SESSION_END_CAUSE_REVOKED_REASONS`):
/// a sign-out, here or at the identity provider, and a reset password.
const SIGNED_OUT: &str = "User logout";
const PASSWORD_RESET: &str = "Password reset";

/// The same (`SessionEndCause.AddressProved`): a session from before somebody first proved the
/// account's address ([`IdentityStore::give_to_owner_of_address`]).
const ADDRESS_PROVED: &str = "Address proved";

/// The same, a private page's reader who signed out (`STATUS_PAGE_SESSION_SIGNED_OUT_REASON`).
const READER_SIGNED_OUT: &str = "User logged out";

/// The same, a reader whose password was set anew
/// (`STATUS_PAGE_SESSION_PASSWORD_CHANGED_REASON`).
pub(crate) const READER_PASSWORD_CHANGED: &str = "Password changed";

/// Who a row OneUptime writes on its own is created by (`RecordActorType.System`).
const SYSTEM_ACTOR: &str = "System";

const USER_COLUMNS: &str = r#""_id", "email", "name", "timezone", "clockFormat", "language",
    "profilePictureId", "password", "passwordSalt", "isPasswordGenerated", "isEmailVerified", "isBlocked",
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
    previous_encryption_secret: Option<String>,
    host: String,
    protocol: HttpProtocol,
    issues_free_custom_domain_certificates: bool,
    first_account_setup_token: RwLock<Option<String>>,
    /// Whether the server bills its projects, and so holds them to their plans.
    is_billing_enabled: bool,
    /// The plans it sells, by which it knows the Free one.
    subscription_plans: SubscriptionPlans,
    /// The server's environment: how it sends email, where `GLOBAL_EMAIL_*` says.
    environment: EnvSource,
    /// Where the sessions it ends are announced (`RealtimeAccessChanges.announce`): nowhere
    /// until [`PgIdentityStore::with_access_changes`] says.
    access_changes: Option<Arc<dyn AccessChangeAnnouncer>>,
    /// Who the sign-ins, the ends of sessions and the teams joined by signing in are recorded by:
    /// nobody until [`PgIdentityStore::with_audit_log`] says.
    session_audit: Option<SessionAudit>,
    /// Observer notified when a new account row is committed (`#15568`).
    account_created: Option<Arc<dyn AccountCreatedObserver>>,
    milestones: ProjectMilestonesRelay,
}

/// The pool, the secret, the setup token and the environment are not printed.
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
    /// encryption secret, addressing private pages on `config`'s host, and
    /// reading how the server sends email from `config`'s environment.
    pub fn new(pool: PgPool, config: &AuthConfig) -> Self {
        Self {
            pool,
            encryption_secret: config.encryption_secret.clone(),
            previous_encryption_secret: config.previous_encryption_secret.clone(),
            host: config.host.clone(),
            protocol: config.protocol,
            issues_free_custom_domain_certificates: false,
            first_account_setup_token: RwLock::new(None),
            is_billing_enabled: config.is_billing_enabled,
            subscription_plans: SubscriptionPlans::default(),
            environment: config.environment.clone(),
            access_changes: None,
            session_audit: None,
            account_created: None,
            milestones: ProjectMilestonesRelay::new(),
        }
    }

    /// The same store, knowing the Free plan by its price too, not only by the name in a
    /// project's row.
    pub fn with_subscription_plans(mut self, plans: SubscriptionPlans) -> Self {
        self.subscription_plans = plans;
        self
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

    /// Returns the underlying PostgreSQL pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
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

    /// The same store, recording with `recorder` who signs in, how each session it ends ended
    /// (issues #6762 and #6790), and which teams somebody joins by signing in (issue #6285), in
    /// the audit log.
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
    /// audit log says which of its readers signed in, and from which address one signed out
    /// (`signed_out_from`). A dashboard's and a form's are not recorded.
    async fn record_readers_ended(
        &self,
        kind: PrivateResourceKind,
        ended: &[Uuid],
        signed_out_from: Option<&str>,
    ) {
        if let (Some(audit), PrivateResourceKind::StatusPage) = (&self.session_audit, kind) {
            audit
                .ended(SessionKind::StatusPageReader, ended, signed_out_from)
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
    /// end. None ended, nothing is said. Each end then goes into the audit log, a sign-out as
    /// one from `signed_out_from`.
    async fn end_sessions_everywhere(&self, ended: Vec<Uuid>, signed_out_from: Option<&str>) {
        self.announce_ended(&ended).await;
        self.record_ended(&ended, signed_out_from).await;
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
    async fn record_ended(&self, ended: &[Uuid], signed_out_from: Option<&str>) {
        if let (Some(audit), false) = (&self.session_audit, ended.is_empty()) {
            audit.ended(SessionKind::User, ended, signed_out_from).await;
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

    /// The refresh token that a renewal gives for `refresh_token`.
    fn successor(&self, refresh_token: &str) -> String {
        successor_of_refresh_token(refresh_token, &self.encryption_secret)
    }

    /// Encrypts `value` for an encrypted column using `encryption_secret`.
    fn encrypt(&self, value: &str) -> String {
        ou_crypto::encrypt(value, &self.encryption_secret)
    }

    /// `value` as Node reads an encrypted column: decrypted when it is
    /// ciphertext (falling back to `previous_encryption_secret` during key
    /// rotation), as written when it was kept before its column was. `None`
    /// when neither secret decrypts it, which can also give an empty text.
    fn decrypted(&self, value: String) -> Option<String> {
        ou_crypto::read_stored_value(
            &value,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
    }

    /// [`Self::decrypted`], empty for what cannot be.
    fn decrypt(&self, value: String) -> String {
        self.decrypted(value).unwrap_or_default()
    }
}

#[cfg(feature = "testing")]
#[path = "../pg_store_testing.rs"]
pub mod testing;
