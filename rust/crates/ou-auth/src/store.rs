//! Pluggable `IdentityStore` async trait and full in-memory reference implementation
//! (`InMemoryIdentityStore`) for end-to-end Identity, Session, SSO/OIDC, Passkey,
//! and StatusPage/Dashboard/Form Private User routes.

use crate::attribution::SignUpAttribution;
use crate::crypto_tokens::generate_opaque_token;
use crate::identity_provider_sign_out::OidcSessionSignIn;
use crate::passkeys::StoredWebAuthnCredential;
use crate::request_origin::{
    build_session_additional_info, read_sign_in_again_reauthenticated_at, truncate_short_text,
    RequestDeviceInfo, RequestOrigin, SessionSignIn, SHORT_TEXT_LIMIT,
};
use crate::saml::{GlobalSsoAttachment, SamlSigningKey, SsoTeamMembershipOutcome};
use crate::server_sending::{
    can_send_email_publicly as eval_can_send_email_publicly,
    is_email_known_not_set_up as eval_is_email_known_not_set_up, ServerEmailConfig,
};
use crate::AuthError;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// What a simulated outage answers a count of backup codes with.
pub const BACKUP_CODES_UNCOUNTED: &str = "The backup codes could not be counted.";
use std::sync::Arc;
use uuid::Uuid;

/// A project's provider that a discovery by email offers
/// (`ProjectSsoDiscovery`'s `PROVIDER_SELECT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredProvider {
    /// The provider's ID.
    pub id: String,
    /// Its project's ID.
    pub project_id: String,
    /// Its project's name, while the project is there to name.
    pub project_name: Option<String>,
    /// Its name.
    pub name: String,
    /// Its description.
    pub description: String,
}

/// Which of a project's providers a discovery by email looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveredProtocol {
    /// `ProjectSSO`, named for a domain in `ProjectSsoDomain`.
    Saml,
    /// `ProjectOIDC`, named for a domain in `ProjectOidcDomain`.
    Oidc,
}

/// A project's domain, and the providers it is named for (`Domain`,
/// `ProjectSsoDomain`, `ProjectOidcDomain`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsoDomainRecord {
    /// The project that owns it.
    pub project_id: String,
    /// The domain, as its project wrote it.
    pub domain: String,
    /// Whether its project proved it owns it (`isVerified`).
    pub is_verified: bool,
    /// The project's SAML providers it is named for.
    pub saml_provider_ids: Vec<String>,
    /// The project's OIDC providers it is named for.
    pub oidc_provider_ids: Vec<String>,
}

/// How a project's people sign in (`ProjectSignInRule`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectSignInRule {
    /// The one provider its people sign in through, when it names one
    /// (`requireSsoWithSsoProviderId`).
    pub required_provider_id: Option<String>,
}

/// Server-wide authentication settings stored in `GlobalConfig`.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct GlobalAuthSettings {
    /// Disable public email/password sign-up.
    pub disable_signup: bool,
    /// Require Global SSO for all non-master-admin sign-ins.
    pub is_sso_required: bool,
    /// Require 2FA of every covered master admin (`MasterAdminTwoFactorRequirement`).
    pub require_two_factor_for_master_admins: bool,
    /// Optional fail-closed simulation flag for tests.
    pub simulate_config_outage: bool,
    /// Optional one-time setup token for self-hosted first-account creation.
    pub first_account_setup_token: Option<String>,
    /// Sign-in links turned off by a master admin (`disableMagicLinkLogin`).
    pub disable_magic_link_login: bool,
    /// The email domains a master admin keeps from signing up, as typed on
    /// Settings > Authentication (`blockedEmailDomains`, read with
    /// `ou_security::email_domain_blocklist`).
    #[serde(default)]
    pub blocked_email_domains: Option<String>,
}

/// The first-account setup token is a secret: it is not printed.
impl std::fmt::Debug for GlobalAuthSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlobalAuthSettings")
            .field("disable_signup", &self.disable_signup)
            .field("is_sso_required", &self.is_sso_required)
            .field(
                "require_two_factor_for_master_admins",
                &self.require_two_factor_for_master_admins,
            )
            .field("simulate_config_outage", &self.simulate_config_outage)
            .field("disable_magic_link_login", &self.disable_magic_link_login)
            .field("blocked_email_domains", &self.blocked_email_domains)
            .finish_non_exhaustive()
    }
}

/// Optional company & profile fields accepted on `POST /identity/signup`
/// (`SignupUser.ts`, `#14490` Finding 4).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignUpProfile {
    /// `User.companyName` (max 100 chars).
    pub company_name: Option<String>,
    /// `User.companyPhoneNumber` (max 30 chars).
    pub company_phone_number: Option<String>,
    /// `User.jobRole` (max 100 chars).
    pub job_role: Option<String>,
    /// `User.companySize` (max 100 chars).
    pub company_size: Option<String>,
    /// `User.referral` (max 100 chars).
    pub referral: Option<String>,
}

impl SignUpProfile {
    /// Returns `true` when at least one profile field is non-empty.
    pub fn has_values(&self) -> bool {
        self.company_name.is_some()
            || self.company_phone_number.is_some()
            || self.job_role.is_some()
            || self.company_size.is_some()
            || self.referral.is_some()
    }
}

/// Persisted OneUptime user record.
#[derive(Clone, Serialize, Deserialize)]
pub struct UserRecord {
    /// User UUID.
    pub id: String,
    /// Lowercase email address.
    pub email: String,
    /// Display name.
    pub name: String,
    /// Optional timezone.
    pub timezone: Option<String>,
    /// The account's 12- or 24-hour clock (`clockFormat`), if it chose one.
    #[serde(default)]
    pub clock_format: Option<String>,
    /// Optional profile picture UUID.
    pub profile_pic_id: Option<String>,
    /// Stored password hash (`scrypt$...` or legacy SHA-256).
    pub password_hash: String,
    /// Per-user 64-hex salt.
    pub password_salt: Option<String>,
    /// Whether the password was randomly generated (SSO-only account).
    pub is_password_generated: bool,
    /// Whether the email address is verified.
    pub is_email_verified: bool,
    /// Whether the account is blocked.
    pub is_blocked: bool,
    /// Whether the account has master admin privileges.
    pub is_master_admin: bool,
    /// Whether the account has 2FA enabled.
    pub enable_two_factor_auth: bool,
    /// The password reset (or set-password) link's token, as Node keeps it:
    /// its hash (`HashedString.hashValue` with the encryption secret), never
    /// the token the email carries.
    pub reset_password_token: Option<String>,
    /// When that link stops working (`resetPasswordExpires`).
    #[serde(default)]
    pub reset_password_expires_at: Option<DateTime<Utc>>,
    /// The sign-in link's token, kept as `reset_password_token` is.
    pub magic_link_token: Option<String>,
    /// When that link stops working (`magicLinkExpires`).
    #[serde(default)]
    pub magic_link_expires_at: Option<DateTime<Utc>>,
}

/// An account's password hash and emailed tokens are not printed.
impl std::fmt::Debug for UserRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserRecord")
            .field("id", &self.id)
            .field("email", &self.email)
            .field("is_password_generated", &self.is_password_generated)
            .field("is_email_verified", &self.is_email_verified)
            .field("is_blocked", &self.is_blocked)
            .field("is_master_admin", &self.is_master_admin)
            .field("enable_two_factor_auth", &self.enable_two_factor_auth)
            .finish_non_exhaustive()
    }
}

/// An authenticator app of an account (`UserTotpAuth`): verified once its
/// person has entered a code from it; until then the enrolment sign-in
/// offers it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TotpAuthenticatorRecord {
    /// `_id`: the `twoFactorAuthId` the second step names.
    pub id: String,
    /// The account's ID (`userId`).
    pub user_id: String,
    /// `name`, as the account shows it.
    pub name: String,
    /// `twoFactorSecret`: base32, as Node keeps it.
    pub secret: String,
    /// `twoFactorOtpUrl`: the `otpauth://` address the app scans.
    pub otp_url: String,
    /// `isVerified`.
    pub is_verified: bool,
}

/// An authenticator's secret is not printed.
impl std::fmt::Debug for TotpAuthenticatorRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TotpAuthenticatorRecord")
            .field("id", &self.id)
            .field("user_id", &self.user_id)
            .field("name", &self.name)
            .field("is_verified", &self.is_verified)
            .finish_non_exhaustive()
    }
}

/// One of an account's backup codes (`UserTwoFactorBackupCode`), kept as its
/// digest ([`crate::crypto_tokens::hash_backup_code`]).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct BackupCodeRecord {
    user_id: String,
    code_hash: String,
    used_at: Option<DateTime<Utc>>,
}

/// When a session signed in, when its person was last active, and when its
/// refresh token expires: what tests of sessions that have lasted move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionTimes {
    /// When it signed in (`createdAt`).
    pub signed_in_at: DateTime<Utc>,
    /// When its person was last active (`lastActiveAt`).
    pub last_active_at: DateTime<Utc>,
    /// When its refresh token expires (`refreshTokenExpiresAt`).
    pub refresh_token_expires_at: DateTime<Utc>,
}

/// Active user session record (`UserSession`).
#[derive(Clone, Serialize, Deserialize)]
pub struct UserSessionRecord {
    /// Session UUID.
    pub id: String,
    /// Owning user UUID.
    pub user_id: String,
    /// Current opaque refresh token (rotated on every refresh).
    pub refresh_token: String,
    /// Refresh token expiry.
    pub refresh_token_expires_at: DateTime<Utc>,
    /// Whether this was a global login.
    pub is_global_login: bool,
    /// Whether this session has been revoked.
    pub is_revoked: bool,
    /// Optional user agent.
    pub user_agent: Option<String>,
    /// Optional IP address (at most 100 chars).
    pub ip_address: Option<String>,
    /// Optional explicit device name (`deviceName`, at most 100 chars).
    #[serde(default)]
    pub device_name: Option<String>,
    /// Optional explicit device type (`deviceType`, at most 100 chars).
    #[serde(default)]
    pub device_type: Option<String>,
    /// Optional explicit device OS (`deviceOS`, at most 100 chars).
    #[serde(default)]
    pub device_os: Option<String>,
    /// Optional explicit device browser (`deviceBrowser`, at most 100 chars).
    #[serde(default)]
    pub device_browser: Option<String>,
    /// Sign-in timestamp.
    pub created_at: DateTime<Utc>,
    /// Last activity timestamp.
    pub last_active_at: DateTime<Utc>,
    /// Whether session recently confirmed re-authentication.
    pub reauthenticated_at: Option<DateTime<Utc>>,
    /// Per-session sign-in & origin metadata (`UserSession.additionalInfo`).
    #[serde(default)]
    pub additional_info: Option<Value>,
    /// The SAML sign-in that gave this session, when one did in a browser.
    #[serde(default)]
    pub saml_sign_in: Option<SamlSessionSignIn>,
    /// What the OpenID Connect sign-in that gave this session kept for the sign-out at its
    /// provider, when one did in a browser with the provider's "Sign out of the identity
    /// provider too" on.
    #[serde(default)]
    pub oidc_sign_in: Option<OidcSessionSignIn>,
}

/// Full input for creating a `UserSession` with client IP, device metadata,
/// and per-session sign-in record (`UserSessionService.createSession`).
#[derive(Debug, Clone)]
pub struct CreateSessionInput {
    /// Owning user UUID.
    pub user_id: String,
    /// Whether this was a global (non-SSO) sign-in.
    pub is_global_login: bool,
    /// Raw `User-Agent` header.
    pub user_agent: Option<String>,
    /// Resolved client IP address.
    pub ip_address: Option<String>,
    /// Explicit device metadata extracted from headers/body.
    pub device: RequestDeviceInfo,
    /// How the session signed in (`additionalInfo`).
    pub sign_in: Option<SessionSignIn>,
    /// Request origin (`signInDevice` / `signInLocation` in `additionalInfo`).
    pub origin: Option<RequestOrigin>,
}

/// The refresh token is a credential: it is not printed.
impl std::fmt::Debug for UserSessionRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserSessionRecord")
            .field("id", &self.id)
            .field("user_id", &self.user_id)
            .field("refresh_token_expires_at", &self.refresh_token_expires_at)
            .field("is_global_login", &self.is_global_login)
            .field("is_revoked", &self.is_revoked)
            .field("created_at", &self.created_at)
            .field("last_active_at", &self.last_active_at)
            .field("reauthenticated_at", &self.reauthenticated_at)
            .finish_non_exhaustive()
    }
}

/// What a browser sign-in through a SAML provider named the person and
/// their session at the provider by, kept on the session it gave, so that
/// provider's own sign-out ends that session and no other (Node keeps it as
/// the session's `identityProviderSignOut`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SamlSessionSignIn {
    /// `ProjectSSO` or `GlobalSSO`.
    pub provider_type: String,
    /// The provider's id.
    pub provider_id: String,
    /// The assertion's `<NameID>`.
    pub name_id: String,
    /// The assertion's `SessionIndex`, when it had one.
    pub session_index: Option<String>,
}

impl SamlSessionSignIn {
    /// Whether `provider_type`'s `provider_id` gave this sign-in, and its
    /// sign-out request (naming `name_id` and, when it names any,
    /// `session_indexes`) names it (Node's `SamlSingleLogout.isNamedBy`).
    pub fn is_named_by(
        &self,
        provider_type: &str,
        provider_id: &str,
        name_id: &str,
        session_indexes: &[String],
    ) -> bool {
        let from_provider = self.provider_type == provider_type
            && self.provider_id.eq_ignore_ascii_case(provider_id);
        let names_session = match (&self.session_index, session_indexes.is_empty()) {
            (Some(index), false) => session_indexes.contains(index),
            _ => true,
        };
        from_provider && self.name_id == name_id && names_session
    }
}

/// Team invitation record for `/sign-up-invitation` & `/invitation-sso-sign-in`.
#[derive(Clone, Serialize, Deserialize)]
pub struct InvitationRecord {
    /// Invitation token / ID.
    pub token: String,
    /// Project UUID.
    pub project_id: String,
    /// Team UUID.
    pub team_id: String,
    /// Invited email address.
    pub email: String,
    /// Whether already accepted.
    pub accepted: bool,
}

/// The invitation's token is a credential: it is not printed.
impl std::fmt::Debug for InvitationRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InvitationRecord")
            .field("project_id", &self.project_id)
            .field("team_id", &self.team_id)
            .field("email", &self.email)
            .field("accepted", &self.accepted)
            .finish_non_exhaustive()
    }
}

/// Configured SAML 2.0 Identity Provider (Project, Global, StatusPage, Dashboard, or Form).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SamlProviderConfig {
    /// Provider UUID.
    pub id: String,
    /// Optional owning resource ID (`projectId`, `statusPageId`, `dashboardId`, `formId`).
    pub owner_id: Option<String>,
    /// Human-readable display name.
    pub name: String,
    /// Description shown on sign-in pages.
    pub description: String,
    /// Whether enabled.
    pub is_enabled: bool,
    /// IdP SSO Sign-On URL.
    pub sign_on_url: String,
    /// Optional IdP Single Logout URL.
    pub sign_out_url: Option<String>,
    /// "Sign Out of the Identity Provider Too" (Node's
    /// `signOutOfIdentityProvider`, off unless turned on): only a provider
    /// with it on takes the identity provider's sign-out messages at
    /// `/idp-logout` and `/global-idp-logout`.
    #[serde(default)]
    pub sign_out_of_identity_provider: bool,
    /// IdP Issuer URI.
    pub issuer_url: String,
    /// IdP X.509 signing certificate PEM.
    pub public_certificate_pem: String,
    /// Default teams to join (Project SSO).
    pub default_team_ids: Vec<String>,
    /// Disable sign-up via this Global SSO provider.
    pub disable_sign_up_with_sso: bool,
    /// Global SSO attached projects.
    pub global_attachments: Vec<GlobalSsoAttachment>,
}

/// Configured OIDC Identity Provider (Project, Global, StatusPage, Dashboard, or Form).
#[derive(Clone, Serialize, Deserialize)]
pub struct OidcProviderConfig {
    /// Provider UUID.
    pub id: String,
    /// Optional owning resource ID.
    pub owner_id: Option<String>,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Whether enabled.
    pub is_enabled: bool,
    /// OIDC discovery URL.
    pub discovery_url: String,
    /// The issuer its ID tokens must name, as its administrator wrote it
    /// (`issuerURL`): compared as written.
    pub issuer_url: String,
    /// Authorization endpoint (cached / direct).
    pub authorization_endpoint: String,
    /// OAuth Client ID.
    pub client_id: String,
    /// OAuth Client Secret.
    pub client_secret: String,
    /// Scopes string (default `"openid email profile"`).
    pub scopes: String,
    /// Email claim name (default `"email"`).
    pub email_claim: String,
    /// Default teams (Project OIDC).
    pub default_team_ids: Vec<String>,
    /// Disable sign-up via this Global OIDC provider.
    pub disable_sign_up_with_sso: bool,
    /// Whether signing out of OneUptime signs out of this provider too
    /// (`signOutOfIdentityProvider`, a project's and the server's providers').
    #[serde(default)]
    pub sign_out_of_identity_provider: bool,
    /// Global OIDC attached projects.
    pub global_attachments: Vec<GlobalSsoAttachment>,
}

/// The client secret is not printed.
impl std::fmt::Debug for OidcProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcProviderConfig")
            .field("id", &self.id)
            .field("owner_id", &self.owner_id)
            .field("name", &self.name)
            .field("is_enabled", &self.is_enabled)
            .field("discovery_url", &self.discovery_url)
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

/// One organization the account has joined that has an enabled Project SAML or
/// OIDC provider (`SsoSignInLinksEmail.findProjects`, #13904).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSsoProject {
    /// Project UUID.
    pub project_id: String,
    /// Project display name.
    pub project_name: String,
}

/// What a sign-up page an invitation opened may display for an unclaimed
/// account (`SignUpInvitationUtil.read`, #13904).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignUpInvitationDetails {
    /// Project UUID.
    pub project_id: String,
    /// Non-empty trimmed project display name.
    pub project_name: String,
    /// Inviter's display name (or email if they have no name), if known.
    pub inviter_name: Option<String>,
    /// Name typed by the inviter for the invitee (`TeamMember.inviteeName`), if set.
    pub invitee_name: Option<String>,
    /// Whether the invitation was already accepted automatically.
    pub is_accepted: bool,
}

/// Reseller partner credential record (`Reseller` in Node).
#[derive(Clone, Serialize, Deserialize)]
pub struct ResellerRecord {
    /// The reseller's id in its sign-in route (`Reseller.resellerId`).
    pub id: String,
    /// Username.
    pub username: String,
    /// The password as Node keeps it (`Reseller.password`, text OneUptime
    /// staff set), compared in constant time at sign-in.
    pub password: String,
}

/// The reseller's password is not printed.
impl std::fmt::Debug for ResellerRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResellerRecord")
            .field("id", &self.id)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

/// A link emailed to an account's address (a row of Node's
/// `EmailVerificationToken` table): it names the account and the address it
/// went to, and stops working at `expires_at`.
#[derive(Clone, PartialEq, Eq)]
pub struct EmailVerificationTokenRecord {
    /// The token the link carries (a UUID).
    pub token: String,
    /// The account it was sent for.
    pub user_id: String,
    /// The address it was sent to.
    pub email: String,
    /// When it stops working.
    pub expires_at: DateTime<Utc>,
    /// When it was made: when the email carrying it was sent (`createdAt`).
    pub created_at: DateTime<Utc>,
}

impl std::fmt::Debug for EmailVerificationTokenRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmailVerificationTokenRecord")
            .field("token", &"<redacted>")
            .field("user_id", &self.user_id)
            .field("email", &self.email)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Private-access resource scope (StatusPage, Dashboard, or Form).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PrivateResourceKind {
    /// Status page private user.
    StatusPage,
    /// Public dashboard private user.
    Dashboard,
    /// Public form private user.
    Form,
}

/// Private resource configuration (for StatusPage, Dashboard, or Form sign-in).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrivateResourceConfig {
    /// Resource kind.
    pub kind: PrivateResourceKind,
    /// Resource UUID.
    pub resource_id: String,
    /// The project it belongs to (`projectId`).
    pub project_id: String,
    /// Whether this resource requires sign-in.
    pub require_sign_in: bool,
    /// Whether password sign-in is allowed (false => SSO only).
    pub allow_password_sign_in: bool,
    /// Whether a status page signs its private users in with emailed links
    /// (`enableMagicLinkLogin`): off unless turned on.
    pub allow_magic_link_sign_in: bool,
    /// Public link base URL for SSO login code redirect.
    pub public_url: String,
    /// The name its emails give it: a status page's title, else its name
    /// (`pageTitle || name`); a dashboard's or a form's name
    /// (`getDashboardName`, `getFormName`).
    pub name: String,
}

/// Extended metadata for a private-access resource (`StatusPage`, `Dashboard`,
/// `Form`) used for archived/master-password refusals and status-page email
/// branding/SMTP delivery (#13939).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrivateResourceDetails {
    /// Core sign-in configuration.
    pub config: PrivateResourceConfig,
    /// Whether the resource is archived (`StatusPage.isArchived`,
    /// `Dashboard.isArchived`) or disabled (`!Form.isEnabled`).
    pub is_archived: bool,
    /// Whether the resource uses master-password protection
    /// (`enableMasterPassword && masterPassword` set).
    pub has_master_password: bool,
    /// The addresses a dashboard's or a form's visitors sign in from (`ipWhitelist`); none
    /// lets every address in.
    pub ip_allowlist: Vec<String>,
    /// Public status-page email logo URL (`StatusPageEmailLogo.getLogoUrl`),
    /// set only when the page is active and its `logoFile` belongs to the page's project.
    pub logo_url: Option<String>,
    /// Optional custom `ProjectSMTPConfig` UUID on a status page (`smtpConfigId`).
    pub smtp_config_id: Option<String>,
}

/// Private user belonging to a StatusPage, Dashboard, or Form.
#[derive(Clone, Serialize, Deserialize)]
pub struct PrivateUserRecord {
    /// Private user UUID.
    pub id: String,
    /// Resource kind.
    pub kind: PrivateResourceKind,
    /// Owning resource UUID.
    pub resource_id: String,
    /// The project it belongs to: its resource's (`projectId`).
    pub project_id: String,
    /// Lowercase email address.
    pub email: String,
    /// Password hash (`scrypt$...`).
    pub password_hash: String,
    /// Password salt.
    pub password_salt: Option<String>,
    /// The password reset link's token, as Node keeps it: its hash
    /// (`HashedString.hashValue` with the encryption secret), never the
    /// token the email carries.
    pub reset_password_token: Option<String>,
    /// When the reset link stops working (`resetPasswordExpires`).
    pub reset_password_expires_at: Option<DateTime<Utc>>,
    /// A status page's sign-in link's token, hashed as the reset link's is.
    pub magic_link_token: Option<String>,
    /// When the sign-in link stops working (`magicLinkExpires`).
    pub magic_link_expires_at: Option<DateTime<Utc>>,
}

/// A private user's password hash and emailed tokens are not printed.
impl std::fmt::Debug for PrivateUserRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivateUserRecord")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("resource_id", &self.resource_id)
            .field("project_id", &self.project_id)
            .field("email", &self.email)
            .finish_non_exhaustive()
    }
}

/// Protocol used by a private SSO session (`StatusPage`, `Dashboard`, or `Form`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PrivateSsoMethod {
    /// SAML 2.0 provider (`StatusPageSSO`, `DashboardSSO`, `FormSSO`).
    Saml,
    /// OpenID Connect provider (`StatusPageOIDC`, `DashboardOIDC`, `FormOIDC`).
    Oidc,
}

/// SSO provider binding recorded on a private user session so revoking, disabling,
/// or ending sign-ins on that provider immediately invalidates its sessions (`#14332`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivateSsoBinding {
    /// Protocol (`Saml` or `Oidc`).
    pub method: PrivateSsoMethod,
    /// Provider UUID.
    pub provider_id: String,
}

/// Active private user session (StatusPage, Dashboard, or Form).
#[derive(Clone, Serialize, Deserialize)]
pub struct PrivateSessionRecord {
    /// Session UUID.
    pub id: String,
    /// Resource kind.
    pub kind: PrivateResourceKind,
    /// Resource UUID.
    pub resource_id: String,
    /// Private user UUID.
    pub user_id: String,
    /// Opaque refresh token.
    pub refresh_token: String,
    /// Session creation timestamp (compared against provider `signInsEndedAt`).
    #[serde(default = "Utc::now")]
    pub created_at: DateTime<Utc>,
    /// Expiry timestamp.
    pub expires_at: DateTime<Utc>,
    /// Revoked flag.
    pub is_revoked: bool,
    /// Optional SSO provider that minted this session (`*SsoId` / `*OidcId`).
    #[serde(default)]
    pub sso_binding: Option<PrivateSsoBinding>,
}

/// The refresh token is a credential: it is not printed.
impl std::fmt::Debug for PrivateSessionRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivateSessionRecord")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("resource_id", &self.resource_id)
            .field("user_id", &self.user_id)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .field("is_revoked", &self.is_revoked)
            .field("sso_binding", &self.sso_binding)
            .finish_non_exhaustive()
    }
}

/// Pluggable persistence backend for all OneUptime Identity HTTP routers.
#[async_trait]
pub trait IdentityStore: Send + Sync + std::fmt::Debug {
    /// Reads global authentication settings (returns `Err` on simulated/real outage -> fail-closed!).
    async fn get_global_settings(&self) -> Result<GlobalAuthSettings, AuthError>;
    /// Whether this server's email channel is set up and able to send publicly
    /// (`ServerSendingStatus.canSendEmailPublicly`, #13938).
    async fn can_send_email_publicly(&self) -> Result<bool, AuthError> {
        Ok(false)
    }
    /// This installation's SAML signing key and its certificate (Node's
    /// `InstanceSamlSigningKeyService.getKeyPair`): the one stored, or one made and stored by
    /// whichever server asks first, so every server signs with the same key. `None` where no
    /// key can be kept.
    async fn instance_saml_signing_key(&self) -> Result<Option<SamlSigningKey>, AuthError> {
        Ok(None)
    }
    /// Whether this server's email channel is positively known to be not set up
    /// (`ServerSendingStatus.isEmailKnownNotSetUp`, #13938, #13904).
    async fn is_email_known_not_set_up(&self) -> Result<bool, AuthError> {
        Ok(false)
    }
    /// Whether the server awaits its first account: it has neither an
    /// account nor a project (`UserService.isAwaitingFirstAccount`), so the
    /// next account to sign up becomes its admin.
    async fn is_awaiting_first_account(&self) -> Result<bool, AuthError>;
    /// Finds a user by case-insensitive email.
    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRecord>, AuthError>;
    /// Finds a user by UUID.
    async fn find_user_by_id(&self, user_id: &str) -> Result<Option<UserRecord>, AuthError>;
    /// Finds a user by reset-password token.
    async fn find_user_by_reset_token(&self, token: &str) -> Result<Option<UserRecord>, AuthError>;
    /// Finds a user by magic-link token.
    async fn find_user_by_magic_link_token(
        &self,
        token: &str,
    ) -> Result<Option<UserRecord>, AuthError>;
    /// Spends `user_id`'s sign-in link if it is still `token_hash` and works
    /// past `now`, and says whether it did: one conditional update, so two
    /// sign-ins racing with one link cannot both spend it (Node's
    /// `UserService.consumeMagicLinkToken`).
    async fn consume_magic_link_token(
        &self,
        user_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, AuthError>;
    /// Saves a whole account: a new one. A route that changes one it read
    /// changes what it means to with [`IdentityStore::update_user`].
    async fn upsert_user(&self, user: UserRecord) -> Result<UserRecord, AuthError>;
    /// Writes what `changed` changes of the account `read`, and nothing else:
    /// whatever somebody changed since it was read - a block, an admin's
    /// right taken away, a new password - stays as they left it. Nothing is
    /// written for an account deleted since.
    async fn update_user(&self, read: &UserRecord, changed: &UserRecord) -> Result<(), AuthError>;
    /// Saves the account a first sign-up makes while the server still has
    /// none (`runFirstMasterAdminElection`): asked again in the step that
    /// saves it, so of two first sign-ups at the same moment one makes the
    /// server's admin. `None`, with nothing saved, once there is one.
    async fn create_first_user(
        &self,
        user: UserRecord,
        attribution: Option<&SignUpAttribution>,
    ) -> Result<Option<UserRecord>, AuthError>;
    /// Creates a new user record and persists any sanitized visitor attribution
    /// columns (`utm*`, `gad*`, `clickIds`, `firstTouchAttribution`) (#14045).
    async fn create_user_with_attribution(
        &self,
        user: UserRecord,
        _attribution: Option<&SignUpAttribution>,
    ) -> Result<UserRecord, AuthError> {
        self.upsert_user(user).await
    }
    /// Reads the stored visitor attribution for `user_id`, if any (#14045).
    async fn get_user_attribution(
        &self,
        _user_id: &str,
    ) -> Result<Option<SignUpAttribution>, AuthError> {
        Ok(None)
    }
    /// Persists the optional company/profile signup columns (`companyName`,
    /// `companyPhoneNumber`, `jobRole`, `companySize`, `referral`) on `User` (`#14490`).
    async fn update_user_signup_profile(
        &self,
        _user_id: &str,
        _profile: &SignUpProfile,
    ) -> Result<(), AuthError> {
        Ok(())
    }
    /// Reads the stored signup profile columns for `user_id`, if any (`#14490`).
    async fn get_user_signup_profile(
        &self,
        _user_id: &str,
    ) -> Result<Option<SignUpProfile>, AuthError> {
        Ok(None)
    }
    /// Reads `User.newUnverifiedTemporaryEmail` for `user_id`, if a pending email change exists.
    async fn find_user_pending_email_change(
        &self,
        _user_id: &str,
    ) -> Result<Option<String>, AuthError> {
        Ok(None)
    }
    /// Sets or clears `User.newUnverifiedTemporaryEmail` for `user_id`.
    async fn set_user_pending_email_change(
        &self,
        _user_id: &str,
        _pending_email: Option<&str>,
    ) -> Result<(), AuthError> {
        Ok(())
    }
    /// Completes a pending email change when `User.newUnverifiedTemporaryEmail` matches
    /// `new_email` (case-insensitive): moves `email` to `new_email`, clears
    /// `newUnverifiedTemporaryEmail`, sets `isEmailVerified = true`, and returns
    /// `(previous_email, updated_user)` (`#14490` Finding 3).
    async fn confirm_user_email_change(
        &self,
        _user_id: &str,
        _new_email: &str,
    ) -> Result<Option<(String, UserRecord)>, AuthError> {
        Ok(None)
    }
    /// Soft-deletes / consumes a used `EmailVerificationToken` row by token string.
    /// Returns `true` when `user_id` has at least one pending (unaccepted) team invitation.
    async fn has_pending_team_invitation(&self, _user_id: &str) -> Result<bool, AuthError> {
        Ok(false)
    }
    /// Stores `user_id`'s password again as `hash` with `salt`, if it is still
    /// `stored_hash` with `stored_salt`, as Node's `verifyHashedColumnValue`
    /// stores a password proved under an old hash: one UPDATE that runs no
    /// hooks (`updateColumnsByIdWithoutHooks`), over only the hash and salt
    /// that were proved, null-safe (`expectedData`), leaving `updatedAt`
    /// (`skipUpdateDateColumn`) and `version` alone, and clearing
    /// `isPasswordGenerated` as every write of a password does.
    async fn upgrade_password_hash(
        &self,
        user_id: &str,
        stored_hash: &str,
        stored_salt: Option<&str>,
        hash: &str,
        salt: &str,
    ) -> Result<(), AuthError>;

    /// Creates a new active `UserSession`.
    async fn create_session(
        &self,
        user_id: &str,
        is_global_login: bool,
        user_agent: Option<String>,
        ip_address: Option<String>,
    ) -> Result<UserSessionRecord, AuthError>;
    /// Creates a new active `UserSession` with full device, IP, and sign-in metadata.
    async fn create_session_with_options(
        &self,
        input: CreateSessionInput,
    ) -> Result<UserSessionRecord, AuthError> {
        self.create_session(
            &input.user_id,
            input.is_global_login,
            input.user_agent,
            input.ip_address,
        )
        .await
    }
    /// Finds a session by ID.
    async fn find_session_by_id(
        &self,
        session_id: &str,
    ) -> Result<Option<UserSessionRecord>, AuthError>;
    /// The live session `refresh_token` names, expired or not
    /// (`UserSessionService.findActiveSessionByRefreshToken`).
    async fn find_live_session_by_refresh_token(
        &self,
        refresh_token: &str,
    ) -> Result<Option<UserSessionRecord>, AuthError>;
    /// Renews live session `session_id` as `renewal` says
    /// (`renewSessionWithNewRefreshToken`): a new refresh token, live for 30
    /// days from now. `None` when the session is no longer live.
    async fn renew_session(
        &self,
        session_id: &str,
        renewal: &SessionRenewal,
    ) -> Result<Option<UserSessionRecord>, AuthError>;
    /// Ends session `session_id` for `reason`, its person last active at
    /// `last_active_at` when that is known (`revokeSessionById`).
    async fn end_session(
        &self,
        session_id: &str,
        reason: &str,
        last_active_at: Option<DateTime<Utc>>,
    ) -> Result<(), AuthError>;
    /// Why the ended session `refresh_token` named was ended: its
    /// `revokedReason` (`getSessionLengthEndReason`).
    async fn session_end_reason(&self, refresh_token: &str) -> Result<Option<String>, AuthError>;
    /// Lists non-revoked sessions for `user_id`.
    async fn list_user_sessions(&self, user_id: &str) -> Result<Vec<UserSessionRecord>, AuthError>;
    /// Ends a live session (if owned by `user_id`, or whoever's it is when
    /// `user_id` is `None`), as a sign-out ends it; `false` when there was
    /// no such live session.
    async fn revoke_session(
        &self,
        session_id: &str,
        user_id: Option<&str>,
    ) -> Result<bool, AuthError>;
    /// Ends all live sessions of `user_id` but `except_session_id`, as a
    /// sign-out ends them.
    async fn revoke_other_sessions(
        &self,
        user_id: &str,
        except_session_id: &str,
    ) -> Result<usize, AuthError>;
    /// Ends all live sessions of `user_id`, as a reset password ends them.
    async fn revoke_all_sessions(&self, user_id: &str) -> Result<usize, AuthError>;
    /// Keeps on session `session_id` the SAML sign-in that gave it.
    async fn record_session_saml_sign_in(
        &self,
        session_id: &str,
        sign_in: SamlSessionSignIn,
    ) -> Result<(), AuthError>;
    /// Keeps on session `session_id` what its OpenID Connect sign-in gave for the sign-out at
    /// the provider, its ID token encrypted where it is stored.
    async fn record_session_oidc_sign_in(
        &self,
        session_id: &str,
        sign_in: OidcSessionSignIn,
    ) -> Result<(), AuthError>;
    /// Forgets what session `session_id` kept for the sign-out at its identity provider, once
    /// the session has ended (`UserSessionService.forgetIdentityProviderSignOut`).
    async fn forget_identity_provider_sign_out(&self, session_id: &str) -> Result<(), AuthError>;

    /// The account's security keys and passkeys, newest first, as Node's
    /// `findBy` sorts them (`UserWebAuthn` where `userId` and `isVerified`).
    async fn list_webauthn_credentials(
        &self,
        user_id: &str,
    ) -> Result<Vec<StoredWebAuthnCredential>, AuthError>;
    /// Finds a WebAuthn credential by `credential_id`.
    async fn find_webauthn_credential_by_cred_id(
        &self,
        credential_id: &str,
    ) -> Result<Option<StoredWebAuthnCredential>, AuthError>;
    /// The account's authenticator apps, verified or not, newest first, as
    /// Node's `findBy` sorts them (`UserTotpAuth` where `userId`).
    async fn list_totp_authenticators(
        &self,
        user_id: &str,
    ) -> Result<Vec<TotpAuthenticatorRecord>, AuthError>;
    /// Saves an authenticator app: a new one, or one whose `is_verified` changed.
    async fn save_totp_authenticator(
        &self,
        authenticator: TotpAuthenticatorRecord,
    ) -> Result<(), AuthError>;
    /// Removes the account's unverified authenticator apps, as a finished
    /// enrolment does (`UserTotpAuthService.deleteBy` where `isVerified: false`).
    async fn delete_unverified_totp_authenticators(&self, user_id: &str) -> Result<(), AuthError>;
    /// How many of the account's backup codes are unspent
    /// (`UserTwoFactorBackupCodeService.countUnusedForUser`).
    async fn count_unused_backup_codes(&self, user_id: &str) -> Result<usize, AuthError>;
    /// Keeps new backup codes, by their digests, for the account
    /// (`generateForUserIfNone`'s rows).
    async fn add_backup_codes(
        &self,
        user_id: &str,
        code_hashes: &[String],
    ) -> Result<(), AuthError>;
    /// Spends the unspent code whose digest is `code_hash`, once: `true` when
    /// this call spent it (`UserTwoFactorBackupCodeService.consumeCode`).
    async fn consume_backup_code(&self, user_id: &str, code_hash: &str) -> Result<bool, AuthError>;
    /// Saves or updates a WebAuthn credential (e.g. registration or updated `signCount`).
    async fn save_webauthn_credential(
        &self,
        cred: StoredWebAuthnCredential,
    ) -> Result<(), AuthError>;

    /// Looks up a pending invitation by token.
    async fn find_invitation(&self, token: &str) -> Result<Option<InvitationRecord>, AuthError>;
    /// Marks an invitation accepted and adds `user_id` to its project/team.
    async fn accept_invitation(&self, token: &str, user_id: &str) -> Result<(), AuthError>;
    /// The invitations to `email`, in any case, not accepted yet: an
    /// account's `TeamMember` rows waiting for it, as this store keeps an
    /// invitation by the address it went to.
    async fn find_pending_invitations(
        &self,
        email: &str,
    ) -> Result<Vec<InvitationRecord>, AuthError>;
    /// Whether `project_id` requires single sign-on and manages its people's
    /// sign-in with it (`Project.requireSsoForLogin` and `manageSignInWithSso`).
    async fn manages_sign_in_with_sso(&self, project_id: &str) -> Result<bool, AuthError>;
    /// Projects `user_id` has joined (accepted invitations only) that have an
    /// enabled project SAML or OIDC provider, ordered by project name ascending,
    /// up to `limit` rows (`SsoSignInLinksEmail.findProjects`, #13904).
    async fn find_user_sso_projects(
        &self,
        _user_id: &str,
        _limit: usize,
    ) -> Result<Vec<UserSsoProject>, AuthError> {
        Ok(Vec::new())
    }
    /// Newest pending (else newest accepted) membership with a non-empty project
    /// name for an unclaimed account (`SignUpInvitationUtil.read`, #13904).
    async fn find_sign_up_invitation_details(
        &self,
        _user_id: &str,
    ) -> Result<Option<SignUpInvitationDetails>, AuthError> {
        Ok(None)
    }
    /// Accepts every pending invitation of `user_id` into `project_id` and
    /// returns how many memberships were accepted (`acceptForClaimedAccount`, #13904).
    async fn accept_project_invitations_for_user(
        &self,
        _project_id: &str,
        _user_id: &str,
    ) -> Result<usize, AuthError> {
        Ok(0)
    }

    /// Stores a link emailed to an account (`EmailVerificationTokenService.create`).
    async fn save_email_verification_token(
        &self,
        record: EmailVerificationTokenRecord,
    ) -> Result<(), AuthError>;
    /// The emailed link carrying `token`, if one is stored.
    async fn find_email_verification_token(
        &self,
        token: &str,
    ) -> Result<Option<EmailVerificationTokenRecord>, AuthError>;
    /// When the account's links made at or after `since` were made, newest
    /// first, at most `limit`: the verification emails it was sent.
    async fn email_verification_send_times(
        &self,
        user_id: &str,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<DateTime<Utc>>, AuthError>;
    /// Deletes the emailed link carrying `token`: `true` only for the one call
    /// that deleted it (`deleteOneBy` answering 1).
    async fn delete_email_verification_token(&self, token: &str) -> Result<bool, AuthError>;

    /// The enabled providers of `protocol` that the projects which proved
    /// they own `domain` (in lowercase) named it for
    /// (`ProjectSsoDiscovery.findProviders`): each project once, where its
    /// oldest such domain row is, and each project's providers oldest first.
    async fn discover_project_providers(
        &self,
        protocol: DiscoveredProtocol,
        domain: &str,
    ) -> Result<Vec<DiscoveredProvider>, AuthError>;

    /// Whether any project has an enabled SAML or OIDC provider
    /// (`SsoSignInMethods.hasProjectSsoProviders`).
    async fn has_enabled_project_sso_providers(&self) -> Result<bool, AuthError>;

    /// `project_id`'s name, while the project is there.
    async fn find_project_name(&self, project_id: &str) -> Result<Option<String>, AuthError>;

    /// How `project_id`'s people sign in, while the project is there
    /// (`ProjectService.getSignInRule`).
    async fn find_project_sign_in_rule(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectSignInRule>, AuthError>;

    /// The IDs of the enabled global providers that reach only the projects
    /// they are attached to (`restrictToAttachedProjects`).
    async fn list_global_providers_kept_to_attached_projects(
        &self,
    ) -> Result<HashSet<String>, AuthError>;

    /// Lists enabled Global SAML & OIDC providers.
    async fn list_global_saml_providers(&self) -> Result<Vec<SamlProviderConfig>, AuthError>;
    async fn list_global_oidc_providers(&self) -> Result<Vec<OidcProviderConfig>, AuthError>;
    /// Lists enabled SAML & OIDC providers owned by `owner_id` (project, status page, dashboard, form).
    async fn list_scoped_saml_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<SamlProviderConfig>, AuthError>;
    async fn list_scoped_oidc_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<OidcProviderConfig>, AuthError>;
    /// Finds a single SAML provider by ID.
    async fn find_saml_provider(&self, id: &str) -> Result<Option<SamlProviderConfig>, AuthError>;
    /// Finds a single OIDC provider by ID.
    async fn find_oidc_provider(&self, id: &str) -> Result<Option<OidcProviderConfig>, AuthError>;
    /// Optional configured `nameClaimName` on an OIDC provider (`#14488` Finding 16).
    async fn find_oidc_name_claim(&self, _id: &str) -> Result<Option<String>, AuthError> {
        Ok(None)
    }

    /// Project SSO Entra objectId binding lookup & atomic bind.
    async fn get_project_sso_binding(
        &self,
        provider_id: &str,
        user_id: &str,
    ) -> Result<Option<String>, AuthError>;
    async fn bind_project_sso_identity(
        &self,
        provider_id: &str,
        user_id: &str,
        object_id: &str,
    ) -> Result<bool, AuthError>;
    /// Project SSO hosted mailbox consent check & grant.
    async fn has_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, AuthError>;
    async fn grant_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<(), AuthError>;
    /// Valid teams of `project_id`, and adding `user_id` to `team_ids` respecting seat limits.
    async fn valid_project_teams(&self, project_id: &str) -> Result<HashSet<String>, AuthError>;
    async fn add_user_to_project_teams(
        &self,
        project_id: &str,
        user_id: &str,
        team_ids: &[String],
    ) -> Result<SsoTeamMembershipOutcome, AuthError>;

    /// Called once a user's email address is verified so default notification
    /// settings can be seeded across every project the user already belongs to
    /// (`#14336`, Node's `UserService.onUpdateSuccess`).
    async fn on_email_verified(&self, _user_id: &str) -> Result<(), AuthError> {
        Ok(())
    }
    /// Projects `user_id` currently belongs to (accepted invitations).
    async fn user_projects(&self, user_id: &str) -> Result<HashSet<String>, AuthError>;

    /// Whether `user_id` has any non-deleted `TeamMember` row in any project, an invitation not
    /// accepted yet included (`TeamMemberService.countBy({ userId })`): a session of the server's
    /// own provider is of use to somebody invited, who accepts in the Dashboard.
    async fn has_any_membership(&self, user_id: &str) -> Result<bool, AuthError> {
        Ok(!self.user_projects(user_id).await?.is_empty())
    }

    /// Whether `user_id` has ANY non-deleted `TeamMember` row (accepted or pending invitation)
    /// in `project_id` (`#14488` Finding 3).
    async fn has_any_project_membership(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, AuthError> {
        Ok(self.user_projects(user_id).await?.contains(project_id))
    }

    /// Accepts all pending `TeamMember` invitations for `user_id` in `project_id` and seeds
    /// default notification settings if any were accepted (`#14488` Finding 3). Returns the
    /// number of accepted rows.
    async fn accept_pending_project_invitations(
        &self,
        _project_id: &str,
        _user_id: &str,
    ) -> Result<usize, AuthError> {
        Ok(0)
    }

    /// Whether single sign-on manages `user`'s sign-in, so their password,
    /// passkeys and two-factor authentication are their identity provider's
    /// (`SsoManagedSignIn.isManagedBySsoFor`, `#14488` Finding 5): never a
    /// master admin's; everybody else's while the server requires single
    /// sign-on; otherwise while they have a project and every one they are in
    /// or invited to requires it and manages sign-in with it.
    async fn is_user_managed_by_sso(&self, user: &UserRecord) -> Result<bool, AuthError> {
        if user.is_master_admin {
            return Ok(false);
        }
        if self.get_global_settings().await?.is_sso_required {
            return Ok(true);
        }
        let mut projects = self.user_projects(&user.id).await?;
        let invitations = self.find_pending_invitations(&user.email).await?;
        projects.extend(invitations.into_iter().map(|i| i.project_id));
        if projects.is_empty() {
            return Ok(false);
        }
        for project in &projects {
            if !self.manages_sign_in_with_sso(project).await? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Reseller lookup.
    async fn find_reseller(&self, reseller_id: &str) -> Result<Option<ResellerRecord>, AuthError>;

    /// Private resource (StatusPage / Dashboard / Form) lookups & session management.
    async fn find_private_resource(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceConfig>, AuthError>;
    /// Extended private resource metadata including archived/enabled state,
    /// master-password mode, status-page email logo URL, and custom SMTP ID (#13939).
    async fn find_private_resource_details(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceDetails>, AuthError> {
        Ok(self
            .find_private_resource(kind, resource_id)
            .await?
            .map(|config| PrivateResourceDetails {
                config,
                is_archived: false,
                has_master_password: false,
                ip_allowlist: Vec::new(),
                logo_url: None,
                smtp_config_id: None,
            }))
    }
    async fn find_private_user_by_email(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        email: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError>;
    async fn find_private_user_by_id(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError>;
    /// The private user of `kind`'s `resource_id` whose reset link's token
    /// hashes to `token_hash`, live or not (`findByResetPasswordToken`).
    async fn find_private_user_by_reset_token(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError>;
    /// Spends the sign-in link of `kind`'s `resource_id` whose token hashes
    /// to `token_hash` if it works past `now`, and answers its private user:
    /// one conditional update, so two requests racing on one link sign in
    /// once (`consumeMagicLinkToken`).
    async fn consume_private_user_magic_link(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PrivateUserRecord>, AuthError>;
    async fn upsert_private_user(
        &self,
        user: PrivateUserRecord,
    ) -> Result<PrivateUserRecord, AuthError>;
    /// [`IdentityStore::upgrade_password_hash`] for the private user
    /// `user_id` of `kind`, whose table keeps no `isPasswordGenerated`.
    async fn upgrade_private_user_password_hash(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
        stored_hash: &str,
        stored_salt: Option<&str>,
        hash: &str,
        salt: &str,
    ) -> Result<(), AuthError>;
    async fn create_private_session(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        user_id: &str,
    ) -> Result<PrivateSessionRecord, AuthError>;
    /// Creates a private session optionally bound to the SAML/OIDC provider that authenticated it.
    async fn create_private_session_with_sso(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        user_id: &str,
        _sso_binding: Option<PrivateSsoBinding>,
    ) -> Result<PrivateSessionRecord, AuthError> {
        self.create_private_session(kind, resource_id, user_id)
            .await
    }
    /// The live private session of `kind` that `refresh_token` names,
    /// expired or not (`findActiveSessionByRefreshToken`).
    async fn find_live_private_session(
        &self,
        kind: PrivateResourceKind,
        refresh_token: &str,
    ) -> Result<Option<PrivateSessionRecord>, AuthError>;
    /// Renews live private session `session_id` of `kind`: a new refresh
    /// token, live for 30 days from now. `None` when it is no longer live.
    async fn renew_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
    ) -> Result<Option<PrivateSessionRecord>, AuthError>;
    /// Ends private session `session_id` of `kind` for `reason`
    /// (`revokeSessionById`).
    async fn end_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        reason: &str,
    ) -> Result<(), AuthError>;
    /// Ends all active private sessions of `private_user_id` for `kind` with
    /// `reason` (`revokeAllSessionsByPrivateUserId`, #13939).
    async fn revoke_all_private_sessions(
        &self,
        _kind: PrivateResourceKind,
        _private_user_id: &str,
        _reason: &str,
    ) -> Result<usize, AuthError> {
        Ok(0)
    }
    /// Ends live private session `session_id`, as a sign-out ends it;
    /// `false` when there was no such live session.
    async fn revoke_private_session(&self, session_id: &str) -> Result<bool, AuthError>;
}

/// What renewing a session writes with its new refresh token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRenewal {
    /// When its person was last active, as the renewal decided.
    pub last_active_at: DateTime<Utc>,
    /// Whether its page reports activity while it is in use
    /// (`reportsActivityWhileInUse`, kept in its `additionalInfo`).
    pub reports_activity_while_in_use: bool,
    /// The user agent that renewed it, when it named one.
    pub user_agent: Option<String>,
    /// The client IP that renewed it, when resolved (`ipAddress`, max 100 chars).
    pub ip_address: Option<String>,
    /// Explicit device name sent at renewal (`deviceName`, max 100 chars).
    pub device_name: Option<String>,
    /// Explicit device type sent at renewal (`deviceType`, max 100 chars).
    pub device_type: Option<String>,
    /// Explicit device OS sent at renewal (`deviceOS`, max 100 chars).
    pub device_os: Option<String>,
    /// Explicit device browser sent at renewal (`deviceBrowser`, max 100 chars).
    pub device_browser: Option<String>,
}

// ============================================================================
// In-Memory Reference Store (Full Implementation for Tests & Local Wiring)
// ============================================================================

#[derive(Debug, Default, Clone)]
struct InMemoryInvitationMeta {
    inviter_user_id: Option<String>,
    invitee_name: Option<String>,
    seq: u64,
}

#[derive(Default)]
struct MemState {
    settings: GlobalAuthSettings,
    users: HashMap<String, UserRecord>,
    sessions: HashMap<String, UserSessionRecord>,
    /// Why each ended session was ended (`revokedReason`).
    session_end_reasons: HashMap<String, String>,
    webauthn: Vec<StoredWebAuthnCredential>,
    totp_authenticators: Vec<TotpAuthenticatorRecord>,
    backup_codes: Vec<BackupCodeRecord>,
    invitations: HashMap<String, InvitationRecord>,
    invitation_meta: HashMap<String, InMemoryInvitationMeta>,
    invitation_seq: u64,
    email_verification_tokens: HashMap<String, EmailVerificationTokenRecord>,
    saml_providers: HashMap<String, SamlProviderConfig>,
    oidc_providers: HashMap<String, OidcProviderConfig>,
    oidc_name_claims: HashMap<String, String>,
    /// Global providers that reach only the projects they are attached to.
    kept_to_attached_projects: HashSet<String>,
    /// The provider each project's people sign in through, by lowercase ID.
    required_providers: HashMap<String, String>,
    /// Projects' domains, oldest first.
    sso_domains: Vec<SsoDomainRecord>,
    /// Projects' names, by lowercase ID.
    project_names: HashMap<String, String>,
    sso_bindings: HashMap<(String, String), String>,
    sso_consents: HashSet<(String, String)>,
    project_teams: HashMap<String, HashSet<String>>,
    project_members: HashMap<String, HashSet<String>>,
    project_seat_limits: HashMap<String, usize>,
    projects_managing_sign_in_with_sso: HashSet<String>,
    resellers: HashMap<String, ResellerRecord>,
    private_resources: HashMap<(PrivateResourceKind, String), PrivateResourceDetails>,
    private_users: HashMap<String, PrivateUserRecord>,
    private_sessions: HashMap<String, PrivateSessionRecord>,
    private_session_end_reasons: HashMap<String, String>,
    provider_sign_ins_ended_at: HashMap<String, DateTime<Utc>>,
    user_attributions: HashMap<String, SignUpAttribution>,
    user_signup_profiles: HashMap<String, SignUpProfile>,
    pending_email_changes: HashMap<String, String>,
    server_email_config: Option<ServerEmailConfig>,
    is_session_revocation_down: bool,
    is_account_store_down: bool,
    is_backup_code_store_down: bool,
}

/// Saves `user` as a new account, with the visitor attribution its sign-up
/// carried.
fn insert_account(
    state: &mut MemState,
    mut user: UserRecord,
    attribution: Option<&SignUpAttribution>,
) -> Result<UserRecord, AuthError> {
    if state.is_account_store_down {
        let refusal = "The account could not be saved.".to_string();
        return Err(AuthError::ServiceUnavailable(refusal));
    }
    user.email = user.email.trim().to_ascii_lowercase();
    state.users.insert(user.id.clone(), user.clone());
    if let Some(attr) = attribution.filter(|a| a.has_stored_values()) {
        state
            .user_attributions
            .insert(user.id.clone(), attr.clone());
    }
    Ok(user)
}

/// Complete thread-safe in-memory `IdentityStore` reference implementation.
#[derive(Default, Clone)]
pub struct InMemoryIdentityStore {
    inner: Arc<RwLock<MemState>>,
}

/// The store holds every account's secrets, and keys some records by their
/// tokens: printing it shows only how much it holds.
impl std::fmt::Debug for InMemoryIdentityStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.inner.read();
        f.debug_struct("InMemoryIdentityStore")
            .field("users", &state.users.len())
            .field("sessions", &state.sessions.len())
            .field("invitations", &state.invitations.len())
            .finish_non_exhaustive()
    }
}

impl InMemoryIdentityStore {
    /// Creates an empty in-memory identity store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records `signInsEndedAt` on an in-memory SAML or OIDC provider for private SSO tests.
    pub fn set_provider_sign_ins_ended_at(&self, provider_id: &str, ended_at: DateTime<Utc>) {
        self.inner
            .write()
            .provider_sign_ins_ended_at
            .insert(provider_id.to_string(), ended_at);
    }

    fn is_private_session_sso_valid(inner: &MemState, session: &PrivateSessionRecord) -> bool {
        match session.sso_binding.as_ref() {
            Some(binding) => {
                let enabled = match binding.method {
                    PrivateSsoMethod::Saml => inner
                        .saml_providers
                        .get(&binding.provider_id)
                        .is_some_and(|p| {
                            p.is_enabled
                                && p.owner_id.as_deref() == Some(session.resource_id.as_str())
                        }),
                    PrivateSsoMethod::Oidc => inner
                        .oidc_providers
                        .get(&binding.provider_id)
                        .is_some_and(|p| {
                            p.is_enabled
                                && p.owner_id.as_deref() == Some(session.resource_id.as_str())
                        }),
                };
                if !enabled {
                    return false;
                }
                if let Some(&ended_at) = inner.provider_sign_ins_ended_at.get(&binding.provider_id)
                {
                    if ended_at > session.created_at {
                        return false;
                    }
                }
                true
            }
            None => {
                if let Some(details) = inner
                    .private_resources
                    .get(&(session.kind, session.resource_id.clone()))
                {
                    if !details.config.allow_password_sign_in {
                        return false;
                    }
                }
                true
            }
        }
    }

    /// Updates global auth settings.
    pub fn set_global_settings(&self, settings: GlobalAuthSettings) {
        self.inner.write().settings = settings;
    }

    /// Configures server email settings (`GlobalConfig` email columns) for
    /// `ServerSendingStatus` checks (`#13938`, `#13904`).
    pub fn set_server_email_config(&self, config: Option<ServerEmailConfig>) {
        self.inner.write().server_email_config = config;
    }

    /// Registers a project's valid team IDs and optional seat limit.
    pub fn seed_project(&self, project_id: &str, team_ids: Vec<String>, seat_limit: Option<usize>) {
        let mut guard = self.inner.write();
        guard.project_teams.insert(
            project_id.to_string(),
            team_ids
                .into_iter()
                .map(|t| t.to_ascii_lowercase())
                .collect(),
        );
        if let Some(lim) = seat_limit {
            guard
                .project_seat_limits
                .insert(project_id.to_string(), lim);
        }
    }

    /// Seeds a SAML provider.
    pub fn seed_saml_provider(&self, provider: SamlProviderConfig) {
        self.inner
            .write()
            .saml_providers
            .insert(provider.id.clone(), provider);
    }

    /// Keeps a project's domain, after the ones kept before it.
    pub fn seed_sso_domain(&self, record: SsoDomainRecord) {
        self.inner.write().sso_domains.push(record);
    }

    /// Names a project.
    pub fn name_project(&self, project_id: &str, name: &str) {
        self.inner
            .write()
            .project_names
            .insert(project_id.to_ascii_lowercase(), name.to_string());
    }

    /// Keeps a global provider to the projects it is attached to.
    pub fn keep_to_attached_projects(&self, provider_id: &str) {
        self.inner
            .write()
            .kept_to_attached_projects
            .insert(provider_id.to_string());
    }

    /// Has `project_id`'s people sign in through `provider_id`.
    pub fn require_provider(&self, project_id: &str, provider_id: &str) {
        self.inner
            .write()
            .required_providers
            .insert(project_id.to_ascii_lowercase(), provider_id.to_string());
    }

    /// Sets the configured `nameClaimName` for an OIDC provider in tests (`#14488` Finding 16).
    pub fn set_oidc_name_claim(&self, provider_id: impl Into<String>, claim: impl Into<String>) {
        self.inner
            .write()
            .oidc_name_claims
            .insert(provider_id.into(), claim.into());
    }

    /// Seeds an OIDC provider.
    pub fn seed_oidc_provider(&self, provider: OidcProviderConfig) {
        self.inner
            .write()
            .oidc_providers
            .insert(provider.id.clone(), provider);
    }

    /// Makes `project_id` require single sign-on and manage its people's
    /// sign-in with it.
    pub fn seed_project_managing_sign_in_with_sso(&self, project_id: &str) {
        self.inner
            .write()
            .projects_managing_sign_in_with_sso
            .insert(project_id.to_ascii_lowercase());
    }

    /// Seeds a team invitation.
    pub fn seed_invitation(&self, invitation: InvitationRecord) {
        self.seed_invitation_with_details(invitation, None, None);
    }

    /// Seeds a team invitation with optional inviter user ID and invitee name
    /// (`TeamMember.createdByUserId`, `TeamMember.inviteeName`, #13904).
    pub fn seed_invitation_with_details(
        &self,
        invitation: InvitationRecord,
        inviter_user_id: Option<String>,
        invitee_name: Option<String>,
    ) {
        let mut guard = self.inner.write();
        guard.invitation_seq = guard.invitation_seq.saturating_add(1);
        let seq = guard.invitation_seq;
        let token = invitation.token.clone();
        guard.invitations.insert(token.clone(), invitation);
        guard.invitation_meta.insert(
            token,
            InMemoryInvitationMeta {
                inviter_user_id,
                invitee_name,
                seq,
            },
        );
    }

    /// Seeds a reseller account.
    pub fn seed_reseller(&self, id: &str, username: &str, password: &str) {
        self.inner.write().resellers.insert(
            id.to_string(),
            ResellerRecord {
                id: id.to_string(),
                username: username.to_string(),
                password: password.to_string(),
            },
        );
    }

    /// Seeds a StatusPage, Dashboard, or Form private-access resource.
    pub fn seed_private_resource(&self, cfg: PrivateResourceConfig) {
        self.seed_private_resource_details(PrivateResourceDetails {
            config: cfg,
            is_archived: false,
            has_master_password: false,
            ip_allowlist: Vec::new(),
            logo_url: None,
            smtp_config_id: None,
        });
    }

    /// Seeds a StatusPage, Dashboard, or Form private-access resource with
    /// full archived, master-password, logo, and custom SMTP metadata (#13939).
    pub fn seed_private_resource_details(&self, details: PrivateResourceDetails) {
        let mut inner = self.inner.write();
        // Its project is one of the server's.
        inner
            .project_teams
            .entry(details.config.project_id.clone())
            .or_default();
        inner.private_resources.insert(
            (details.config.kind, details.config.resource_id.clone()),
            details,
        );
    }

    /// Makes revoking a session fail until turned off again, as a database
    /// that is down would (for tests of what a failed sign-out answers).
    pub fn simulate_session_revocation_outage(&self, is_down: bool) {
        self.inner.write().is_session_revocation_down = is_down;
    }

    /// Makes saving an account, or a link mailed to it, fail until turned off
    /// again, as a database that is down would (for tests of work that
    /// cannot save one).
    pub fn simulate_account_store_outage(&self, is_down: bool) {
        self.inner.write().is_account_store_down = is_down;
    }

    /// Makes counting an account's backup codes fail until turned off again
    /// (for tests of what is answered without the count).
    pub fn simulate_backup_code_outage(&self, is_down: bool) {
        self.inner.write().is_backup_code_store_down = is_down;
    }

    /// Removes an account and nothing else that names it (for tests of
    /// what is left behind by an account that is gone).
    pub fn remove_user(&self, user_id: &str) {
        self.inner.write().users.remove(user_id);
    }

    /// Removes a private user and nothing else that names them (for tests
    /// of what is left behind by a person who is gone).
    pub fn remove_private_user(&self, user_id: &str) {
        self.inner.write().private_users.remove(user_id);
    }

    /// Marks an existing session as recently re-authenticated (for WebAuthn registration tests).
    pub fn mark_session_reauthenticated(&self, session_id: &str) {
        if let Some(s) = self.inner.write().sessions.get_mut(session_id) {
            s.reauthenticated_at = Some(Utc::now());
        }
    }

    /// Moves session `session_id`'s times to `times` (for tests of
    /// sessions that have lasted).
    pub fn set_session_times(&self, session_id: &str, times: &SessionTimes) {
        let mut inner = self.inner.write();
        inner
            .sessions
            .entry(session_id.to_string())
            .and_modify(|s| {
                s.created_at = times.signed_in_at;
                s.last_active_at = times.last_active_at;
                s.refresh_token_expires_at = times.refresh_token_expires_at;
            });
    }

    /// Moves private session `session_id`'s expiry to `expires_at`.
    pub fn set_private_session_expiry(&self, session_id: &str, expires_at: DateTime<Utc>) {
        let mut inner = self.inner.write();
        inner
            .private_sessions
            .entry(session_id.to_string())
            .and_modify(|s| s.expires_at = expires_at);
    }
}

#[async_trait]
impl IdentityStore for InMemoryIdentityStore {
    async fn get_global_settings(&self) -> Result<GlobalAuthSettings, AuthError> {
        let cfg = self.inner.read().settings.clone();
        if cfg.simulate_config_outage {
            return Err(AuthError::ServiceUnavailable(
                "Global auth configuration is unavailable.".to_string(),
            ));
        }
        Ok(cfg)
    }

    async fn can_send_email_publicly(&self) -> Result<bool, AuthError> {
        let guard = self.inner.read();
        if guard.settings.simulate_config_outage {
            return Ok(false);
        }
        let env = ou_config::EnvSource::new();
        Ok(eval_can_send_email_publicly(
            guard.server_email_config.as_ref(),
            &env,
        ))
    }

    async fn is_email_known_not_set_up(&self) -> Result<bool, AuthError> {
        let guard = self.inner.read();
        if guard.settings.simulate_config_outage {
            return Ok(false);
        }
        let env = ou_config::EnvSource::new();
        Ok(eval_is_email_known_not_set_up(
            guard.server_email_config.as_ref(),
            &env,
        ))
    }

    async fn is_awaiting_first_account(&self) -> Result<bool, AuthError> {
        let inner = self.inner.read();
        if inner.is_account_store_down {
            let refusal = "The accounts could not be counted.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        Ok(inner.users.is_empty() && inner.project_teams.is_empty())
    }

    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRecord>, AuthError> {
        let target = email.trim().to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .users
            .values()
            .find(|u| u.email == target)
            .cloned())
    }

    async fn find_user_by_id(&self, user_id: &str) -> Result<Option<UserRecord>, AuthError> {
        Ok(self.inner.read().users.get(user_id).cloned())
    }

    async fn find_user_by_reset_token(&self, token: &str) -> Result<Option<UserRecord>, AuthError> {
        Ok(self
            .inner
            .read()
            .users
            .values()
            .find(|u| u.reset_password_token.as_deref() == Some(token))
            .cloned())
    }

    async fn find_user_by_magic_link_token(
        &self,
        token: &str,
    ) -> Result<Option<UserRecord>, AuthError> {
        Ok(self
            .inner
            .read()
            .users
            .values()
            .find(|u| u.magic_link_token.as_deref() == Some(token))
            .cloned())
    }

    async fn consume_magic_link_token(
        &self,
        user_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, AuthError> {
        let mut inner = self.inner.write();
        let Some(user) = inner.users.get_mut(user_id) else {
            return Ok(false);
        };
        let is_live = user.magic_link_token.as_deref() == Some(token_hash)
            && user.magic_link_expires_at.is_some_and(|at| at > now);
        if is_live {
            user.magic_link_token = None;
            user.magic_link_expires_at = None;
        }
        Ok(is_live)
    }

    async fn upsert_user(&self, mut user: UserRecord) -> Result<UserRecord, AuthError> {
        user.email = user.email.trim().to_ascii_lowercase();
        let mut inner = self.inner.write();
        if inner.is_account_store_down {
            let refusal = "The account could not be saved.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        inner.users.insert(user.id.clone(), user.clone());
        Ok(user)
    }

    async fn update_user(&self, read: &UserRecord, changed: &UserRecord) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        if inner.is_account_store_down {
            let refusal = "The account could not be saved.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        if let Some(kept) = inner.users.get_mut(&read.id) {
            macro_rules! write_changed {
                ($($field:ident),+ $(,)?) => {$(
                    if read.$field != changed.$field {
                        kept.$field = changed.$field.clone();
                    }
                )+};
            }
            write_changed!(
                email,
                name,
                timezone,
                clock_format,
                profile_pic_id,
                password_hash,
                password_salt,
                is_password_generated,
                is_email_verified,
                is_blocked,
                is_master_admin,
                enable_two_factor_auth,
                reset_password_token,
                reset_password_expires_at,
                magic_link_token,
                magic_link_expires_at,
            );
        }
        Ok(())
    }

    async fn create_first_user(
        &self,
        user: UserRecord,
        attribution: Option<&SignUpAttribution>,
    ) -> Result<Option<UserRecord>, AuthError> {
        let mut inner = self.inner.write();
        if !inner.users.is_empty() || !inner.project_teams.is_empty() {
            return Ok(None);
        }
        insert_account(&mut inner, user, attribution).map(Some)
    }

    async fn create_user_with_attribution(
        &self,
        user: UserRecord,
        attribution: Option<&SignUpAttribution>,
    ) -> Result<UserRecord, AuthError> {
        insert_account(&mut self.inner.write(), user, attribution)
    }

    async fn get_user_attribution(
        &self,
        user_id: &str,
    ) -> Result<Option<SignUpAttribution>, AuthError> {
        Ok(self.inner.read().user_attributions.get(user_id).cloned())
    }

    async fn update_user_signup_profile(
        &self,
        user_id: &str,
        profile: &SignUpProfile,
    ) -> Result<(), AuthError> {
        if profile.has_values() {
            self.inner
                .write()
                .user_signup_profiles
                .insert(user_id.to_string(), profile.clone());
        }
        Ok(())
    }

    async fn get_user_signup_profile(
        &self,
        user_id: &str,
    ) -> Result<Option<SignUpProfile>, AuthError> {
        Ok(self.inner.read().user_signup_profiles.get(user_id).cloned())
    }

    async fn find_user_pending_email_change(
        &self,
        user_id: &str,
    ) -> Result<Option<String>, AuthError> {
        Ok(self
            .inner
            .read()
            .pending_email_changes
            .get(user_id)
            .cloned())
    }

    async fn set_user_pending_email_change(
        &self,
        user_id: &str,
        pending_email: Option<&str>,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        match pending_email.map(str::trim).filter(|s| !s.is_empty()) {
            Some(email) => {
                inner
                    .pending_email_changes
                    .insert(user_id.to_string(), email.to_ascii_lowercase());
            }
            None => {
                inner.pending_email_changes.remove(user_id);
            }
        }
        Ok(())
    }

    async fn confirm_user_email_change(
        &self,
        user_id: &str,
        new_email: &str,
    ) -> Result<Option<(String, UserRecord)>, AuthError> {
        let normalized = new_email.trim().to_ascii_lowercase();
        let mut inner = self.inner.write();
        let matches = inner
            .pending_email_changes
            .get(user_id)
            .is_some_and(|pending| pending.eq_ignore_ascii_case(&normalized));
        if !matches {
            return Ok(None);
        }
        let Some(user) = inner.users.get_mut(user_id) else {
            return Ok(None);
        };
        let old_email = user.email.clone();
        user.email = normalized;
        user.is_email_verified = true;
        let updated = user.clone();
        inner.pending_email_changes.remove(user_id);
        Ok(Some((old_email, updated)))
    }

    async fn has_pending_team_invitation(&self, user_id: &str) -> Result<bool, AuthError> {
        let inner = self.inner.read();
        let Some(user) = inner.users.get(user_id) else {
            return Ok(false);
        };
        Ok(inner
            .invitations
            .values()
            .any(|inv| inv.email.eq_ignore_ascii_case(&user.email) && !inv.accepted))
    }

    async fn upgrade_password_hash(
        &self,
        user_id: &str,
        stored_hash: &str,
        stored_salt: Option<&str>,
        hash: &str,
        salt: &str,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        if inner.is_account_store_down {
            let refusal = "The password could not be stored again.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        let user = inner.users.get_mut(user_id).filter(|user| {
            user.password_hash == stored_hash && user.password_salt.as_deref() == stored_salt
        });
        if let Some(user) = user {
            user.password_hash = hash.to_string();
            user.password_salt = Some(salt.to_string());
            user.is_password_generated = false;
        }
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
        let now = Utc::now();
        let additional_info = build_session_additional_info(
            input.is_global_login,
            input.sign_in.as_ref(),
            input.origin.as_ref(),
        );
        let reauthenticated_at = read_sign_in_again_reauthenticated_at(Some(&additional_info));
        let rec = UserSessionRecord {
            id: Uuid::new_v4().to_string(),
            user_id: input.user_id,
            refresh_token: generate_opaque_token(),
            refresh_token_expires_at: now + ChronoDuration::days(30),
            is_global_login: input.is_global_login,
            is_revoked: false,
            user_agent: input.user_agent,
            ip_address: truncate_short_text(input.ip_address.as_deref(), SHORT_TEXT_LIMIT),
            device_name: truncate_short_text(input.device.device_name.as_deref(), SHORT_TEXT_LIMIT),
            device_type: truncate_short_text(input.device.device_type.as_deref(), SHORT_TEXT_LIMIT),
            device_os: truncate_short_text(input.device.device_os.as_deref(), SHORT_TEXT_LIMIT),
            device_browser: truncate_short_text(
                input.device.device_browser.as_deref(),
                SHORT_TEXT_LIMIT,
            ),
            created_at: now,
            last_active_at: now,
            reauthenticated_at,
            additional_info: Some(additional_info),
            saml_sign_in: None,
            oidc_sign_in: None,
        };
        self.inner
            .write()
            .sessions
            .insert(rec.id.clone(), rec.clone());
        Ok(rec)
    }

    async fn record_session_saml_sign_in(
        &self,
        session_id: &str,
        sign_in: SamlSessionSignIn,
    ) -> Result<(), AuthError> {
        self.inner
            .write()
            .sessions
            .entry(session_id.to_string())
            .and_modify(|s| s.saml_sign_in = Some(sign_in));
        Ok(())
    }

    async fn record_session_oidc_sign_in(
        &self,
        session_id: &str,
        sign_in: OidcSessionSignIn,
    ) -> Result<(), AuthError> {
        self.inner
            .write()
            .sessions
            .entry(session_id.to_string())
            .and_modify(|s| s.oidc_sign_in = Some(sign_in));
        Ok(())
    }

    async fn forget_identity_provider_sign_out(&self, session_id: &str) -> Result<(), AuthError> {
        if let Some(session) = self.inner.write().sessions.get_mut(session_id) {
            session.saml_sign_in = None;
            session.oidc_sign_in = None;
        }
        Ok(())
    }

    async fn find_session_by_id(
        &self,
        session_id: &str,
    ) -> Result<Option<UserSessionRecord>, AuthError> {
        Ok(self.inner.read().sessions.get(session_id).cloned())
    }

    async fn find_live_session_by_refresh_token(
        &self,
        refresh_token: &str,
    ) -> Result<Option<UserSessionRecord>, AuthError> {
        let inner = self.inner.read();
        let live = inner
            .sessions
            .values()
            .find(|s| !s.is_revoked && s.refresh_token == refresh_token);
        Ok(live.cloned())
    }

    async fn renew_session(
        &self,
        session_id: &str,
        renewal: &SessionRenewal,
    ) -> Result<Option<UserSessionRecord>, AuthError> {
        let mut inner = self.inner.write();
        let live = inner.sessions.get_mut(session_id).filter(|s| !s.is_revoked);
        Ok(live.map(|session| {
            session.refresh_token = generate_opaque_token();
            session.refresh_token_expires_at = Utc::now() + ChronoDuration::days(30);
            session.last_active_at = renewal.last_active_at;
            if let Some(user_agent) = &renewal.user_agent {
                session.user_agent = Some(user_agent.clone());
            }
            if let Some(ip) = truncate_short_text(renewal.ip_address.as_deref(), SHORT_TEXT_LIMIT) {
                session.ip_address = Some(ip);
            }
            if let Some(name) =
                truncate_short_text(renewal.device_name.as_deref(), SHORT_TEXT_LIMIT)
            {
                session.device_name = Some(name);
            }
            if let Some(kind) =
                truncate_short_text(renewal.device_type.as_deref(), SHORT_TEXT_LIMIT)
            {
                session.device_type = Some(kind);
            }
            if let Some(os) = truncate_short_text(renewal.device_os.as_deref(), SHORT_TEXT_LIMIT) {
                session.device_os = Some(os);
            }
            if let Some(browser) =
                truncate_short_text(renewal.device_browser.as_deref(), SHORT_TEXT_LIMIT)
            {
                session.device_browser = Some(browser);
            }
            session.clone()
        }))
    }

    async fn end_session(
        &self,
        session_id: &str,
        reason: &str,
        last_active_at: Option<DateTime<Utc>>,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.is_revoked = true;
            session.last_active_at = last_active_at.unwrap_or(session.last_active_at);
            let reasons = &mut inner.session_end_reasons;
            reasons.insert(session_id.to_string(), reason.to_string());
        }
        Ok(())
    }

    async fn session_end_reason(&self, refresh_token: &str) -> Result<Option<String>, AuthError> {
        let inner = self.inner.read();
        let ended = inner
            .sessions
            .values()
            .find(|s| s.is_revoked && s.refresh_token == refresh_token);
        Ok(ended.and_then(|s| inner.session_end_reasons.get(&s.id).cloned()))
    }

    async fn list_user_sessions(&self, user_id: &str) -> Result<Vec<UserSessionRecord>, AuthError> {
        let now = Utc::now();
        Ok(self
            .inner
            .read()
            .sessions
            .values()
            .filter(|s| s.user_id == user_id && !s.is_revoked && s.refresh_token_expires_at > now)
            .cloned()
            .collect())
    }

    async fn revoke_session(
        &self,
        session_id: &str,
        user_id: Option<&str>,
    ) -> Result<bool, AuthError> {
        let mut guard = self.inner.write();
        if guard.is_session_revocation_down {
            return Err(AuthError::ServiceUnavailable(
                "The session could not be revoked.".to_string(),
            ));
        }
        if let Some(s) = guard.sessions.get_mut(session_id) {
            if !s.is_revoked && user_id.is_none_or(|uid| s.user_id == uid) {
                s.is_revoked = true;
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn revoke_other_sessions(
        &self,
        user_id: &str,
        except_session_id: &str,
    ) -> Result<usize, AuthError> {
        let mut guard = self.inner.write();
        let mut count = 0;
        for s in guard.sessions.values_mut() {
            if s.user_id == user_id && s.id != except_session_id && !s.is_revoked {
                s.is_revoked = true;
                count += 1;
            }
        }
        Ok(count)
    }

    async fn revoke_all_sessions(&self, user_id: &str) -> Result<usize, AuthError> {
        let mut guard = self.inner.write();
        let mut count = 0;
        for s in guard.sessions.values_mut() {
            if s.user_id == user_id && !s.is_revoked {
                s.is_revoked = true;
                count += 1;
            }
        }
        Ok(count)
    }

    async fn list_webauthn_credentials(
        &self,
        user_id: &str,
    ) -> Result<Vec<StoredWebAuthnCredential>, AuthError> {
        Ok(self
            .inner
            .read()
            .webauthn
            .iter()
            .rev()
            .filter(|c| c.user_id == user_id)
            .cloned()
            .collect())
    }

    async fn find_webauthn_credential_by_cred_id(
        &self,
        credential_id: &str,
    ) -> Result<Option<StoredWebAuthnCredential>, AuthError> {
        Ok(self
            .inner
            .read()
            .webauthn
            .iter()
            .find(|c| c.credential_id == credential_id)
            .cloned())
    }

    async fn save_webauthn_credential(
        &self,
        cred: StoredWebAuthnCredential,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        let credentials = &mut inner.webauthn;
        match credentials.iter_mut().find(|kept| kept.id == cred.id) {
            Some(kept) => *kept = cred,
            None => credentials.push(cred),
        }
        Ok(())
    }

    async fn list_totp_authenticators(
        &self,
        user_id: &str,
    ) -> Result<Vec<TotpAuthenticatorRecord>, AuthError> {
        Ok(self
            .inner
            .read()
            .totp_authenticators
            .iter()
            .rev()
            .filter(|a| a.user_id == user_id)
            .cloned()
            .collect())
    }

    async fn save_totp_authenticator(
        &self,
        authenticator: TotpAuthenticatorRecord,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        let authenticators = &mut inner.totp_authenticators;
        match authenticators
            .iter_mut()
            .find(|kept| kept.id == authenticator.id)
        {
            Some(kept) => *kept = authenticator,
            None => authenticators.push(authenticator),
        }
        Ok(())
    }

    async fn delete_unverified_totp_authenticators(&self, user_id: &str) -> Result<(), AuthError> {
        self.inner
            .write()
            .totp_authenticators
            .retain(|kept| kept.user_id != user_id || kept.is_verified);
        Ok(())
    }

    async fn count_unused_backup_codes(&self, user_id: &str) -> Result<usize, AuthError> {
        let inner = self.inner.read();
        if inner.is_backup_code_store_down {
            return Err(AuthError::ServiceUnavailable(
                BACKUP_CODES_UNCOUNTED.to_string(),
            ));
        }
        Ok(inner
            .backup_codes
            .iter()
            .filter(|c| c.user_id == user_id && c.used_at.is_none())
            .count())
    }

    async fn add_backup_codes(
        &self,
        user_id: &str,
        code_hashes: &[String],
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        inner
            .backup_codes
            .extend(code_hashes.iter().map(|hash| BackupCodeRecord {
                user_id: user_id.to_string(),
                code_hash: hash.clone(),
                used_at: None,
            }));
        Ok(())
    }

    async fn consume_backup_code(&self, user_id: &str, code_hash: &str) -> Result<bool, AuthError> {
        let mut inner = self.inner.write();
        let unspent = inner
            .backup_codes
            .iter_mut()
            .find(|c| c.user_id == user_id && c.code_hash == code_hash && c.used_at.is_none());
        Ok(unspent
            .map(|code| code.used_at = Some(Utc::now()))
            .is_some())
    }

    async fn find_invitation(&self, token: &str) -> Result<Option<InvitationRecord>, AuthError> {
        Ok(self.inner.read().invitations.get(token).cloned())
    }

    async fn accept_invitation(&self, token: &str, user_id: &str) -> Result<(), AuthError> {
        let mut guard = self.inner.write();
        let project_id = guard.invitations.get_mut(token).map(|inv| {
            inv.accepted = true;
            inv.project_id.clone()
        });
        if let Some(pid) = project_id {
            guard
                .project_members
                .entry(pid)
                .or_default()
                .insert(user_id.to_string());
        }
        Ok(())
    }

    async fn find_pending_invitations(
        &self,
        email: &str,
    ) -> Result<Vec<InvitationRecord>, AuthError> {
        let email = email.to_lowercase();
        Ok(self
            .inner
            .read()
            .invitations
            .values()
            .filter(|i| !i.accepted && i.email.to_lowercase() == email)
            .cloned()
            .collect())
    }

    async fn manages_sign_in_with_sso(&self, project_id: &str) -> Result<bool, AuthError> {
        Ok(self
            .inner
            .read()
            .projects_managing_sign_in_with_sso
            .contains(&project_id.to_ascii_lowercase()))
    }

    async fn find_user_sso_projects(
        &self,
        user_id: &str,
        limit: usize,
    ) -> Result<Vec<UserSsoProject>, AuthError> {
        let guard = self.inner.read();
        let mut joined: HashSet<String> = guard
            .project_members
            .iter()
            .filter(|(_, members)| members.contains(user_id))
            .map(|(pid, _)| pid.clone())
            .collect();
        if let Some(user) = guard.users.get(user_id) {
            let email = user.email.to_lowercase();
            for inv in guard.invitations.values() {
                if inv.accepted && inv.email.to_lowercase() == email {
                    joined.insert(inv.project_id.clone());
                }
            }
        }
        let mut projects: Vec<UserSsoProject> = joined
            .into_iter()
            .filter(|pid| {
                let has_saml = guard
                    .saml_providers
                    .values()
                    .any(|p| p.is_enabled && p.owner_id.as_deref() == Some(pid.as_str()));
                let has_oidc = guard
                    .oidc_providers
                    .values()
                    .any(|p| p.is_enabled && p.owner_id.as_deref() == Some(pid.as_str()));
                has_saml || has_oidc
            })
            .map(|pid| {
                let name = guard
                    .project_names
                    .get(&pid.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_else(|| "Project".to_string());
                UserSsoProject {
                    project_id: pid,
                    project_name: name,
                }
            })
            .collect();
        projects.sort_by(|a, b| {
            a.project_name
                .cmp(&b.project_name)
                .then_with(|| a.project_id.cmp(&b.project_id))
        });
        projects.truncate(limit);
        Ok(projects)
    }

    async fn find_sign_up_invitation_details(
        &self,
        user_id: &str,
    ) -> Result<Option<SignUpInvitationDetails>, AuthError> {
        let guard = self.inner.read();
        let Some(user) = guard.users.get(user_id) else {
            return Ok(None);
        };
        let email = user.email.to_lowercase();
        let mut candidates: Vec<(
            &InvitationRecord,
            u64,
            String,
            Option<&InMemoryInvitationMeta>,
        )> = guard
            .invitations
            .values()
            .filter(|inv| inv.email.to_lowercase() == email)
            .filter_map(|inv| {
                let raw_name = guard
                    .project_names
                    .get(&inv.project_id.to_ascii_lowercase())
                    .map(String::as_str)
                    .unwrap_or("Project");
                let trimmed = raw_name.trim();
                if trimmed.is_empty() {
                    return None;
                }
                let meta = guard.invitation_meta.get(&inv.token);
                let seq = meta.map_or(0, |m| m.seq);
                Some((inv, seq, trimmed.to_string(), meta))
            })
            .collect();
        // Prefer pending (`!accepted`) first, then newest (`seq` descending).
        candidates.sort_by(|a, b| a.0.accepted.cmp(&b.0.accepted).then_with(|| b.1.cmp(&a.1)));
        let Some((inv, _, project_name, meta)) = candidates.into_iter().next() else {
            return Ok(None);
        };
        let inviter_name = meta
            .and_then(|m| m.inviter_user_id.as_deref())
            .and_then(|id| guard.users.get(id))
            .and_then(|inviter| {
                let n = inviter.name.trim();
                if !n.is_empty() {
                    Some(n.to_string())
                } else {
                    let e = inviter.email.trim();
                    (!e.is_empty()).then(|| e.to_string())
                }
            });
        let invitee_name = meta
            .and_then(|m| m.invitee_name.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        Ok(Some(SignUpInvitationDetails {
            project_id: inv.project_id.clone(),
            project_name,
            inviter_name,
            invitee_name,
            is_accepted: inv.accepted,
        }))
    }

    async fn accept_project_invitations_for_user(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, AuthError> {
        let mut guard = self.inner.write();
        let Some(email) = guard.users.get(user_id).map(|u| u.email.to_lowercase()) else {
            return Ok(0);
        };
        let mut accepted = 0usize;
        for inv in guard.invitations.values_mut() {
            if !inv.accepted
                && inv.project_id.eq_ignore_ascii_case(project_id)
                && inv.email.to_lowercase() == email
            {
                inv.accepted = true;
                accepted += 1;
            }
        }
        if accepted > 0 {
            guard
                .project_members
                .entry(project_id.to_string())
                .or_default()
                .insert(user_id.to_string());
        }
        Ok(accepted)
    }

    async fn save_email_verification_token(
        &self,
        record: EmailVerificationTokenRecord,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        if inner.is_account_store_down {
            return Err(AuthError::ServiceUnavailable(
                "The link could not be saved.".to_string(),
            ));
        }
        inner
            .email_verification_tokens
            .insert(record.token.to_ascii_lowercase(), record);
        Ok(())
    }

    async fn email_verification_send_times(
        &self,
        user_id: &str,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<DateTime<Utc>>, AuthError> {
        let inner = self.inner.read();
        let mut sent: Vec<DateTime<Utc>> = inner
            .email_verification_tokens
            .values()
            .filter(|link| link.user_id == user_id && link.created_at >= since)
            .map(|link| link.created_at)
            .collect();
        sent.sort_unstable_by(|a, b| b.cmp(a));
        sent.truncate(limit);
        Ok(sent)
    }

    async fn find_email_verification_token(
        &self,
        token: &str,
    ) -> Result<Option<EmailVerificationTokenRecord>, AuthError> {
        let key = token.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .email_verification_tokens
            .get(&key)
            .cloned())
    }

    async fn delete_email_verification_token(&self, token: &str) -> Result<bool, AuthError> {
        let key = token.to_ascii_lowercase();
        Ok(self
            .inner
            .write()
            .email_verification_tokens
            .remove(&key)
            .is_some())
    }

    async fn discover_project_providers(
        &self,
        protocol: DiscoveredProtocol,
        domain: &str,
    ) -> Result<Vec<DiscoveredProvider>, AuthError> {
        let guard = self.inner.read();
        // Each project once, where its oldest verified row of the domain is.
        let mut projects: Vec<(String, Vec<&String>)> = Vec::new();
        let verified = guard
            .sso_domains
            .iter()
            .filter(|row| row.is_verified && row.domain.to_lowercase() == domain);
        for row in verified {
            let project = row.project_id.to_ascii_lowercase();
            let named = match protocol {
                DiscoveredProtocol::Saml => &row.saml_provider_ids,
                DiscoveredProtocol::Oidc => &row.oidc_provider_ids,
            };
            match projects.iter_mut().find(|(seen, _)| *seen == project) {
                Some((_, ids)) => ids.extend(named),
                None => projects.push((project, named.iter().collect())),
            }
        }
        let mut found = Vec::new();
        for (project, ids) in projects {
            let mut listed = HashSet::new();
            for id in ids {
                let provider = match protocol {
                    DiscoveredProtocol::Saml => guard
                        .saml_providers
                        .get(id)
                        .map(|p| (&p.owner_id, &p.name, &p.description, p.is_enabled)),
                    DiscoveredProtocol::Oidc => guard
                        .oidc_providers
                        .get(id)
                        .map(|p| (&p.owner_id, &p.name, &p.description, p.is_enabled)),
                };
                let Some((Some(owner), name, description, true)) = provider else {
                    continue;
                };
                if owner.to_ascii_lowercase() == project && listed.insert(id) {
                    found.push(DiscoveredProvider {
                        id: id.clone(),
                        project_id: owner.clone(),
                        project_name: guard.project_names.get(&project).cloned(),
                        name: name.clone(),
                        description: description.clone(),
                    });
                }
            }
        }
        Ok(found)
    }

    async fn has_enabled_project_sso_providers(&self) -> Result<bool, AuthError> {
        let guard = self.inner.read();
        // A provider whose owner is a status page, a dashboard or a form is
        // not a project's.
        let is_project = |owner: &Option<String>| {
            owner.as_ref().is_some_and(|owner| {
                !guard
                    .private_resources
                    .keys()
                    .any(|(_, id)| id.eq_ignore_ascii_case(owner))
            })
        };
        let saml = guard
            .saml_providers
            .values()
            .any(|p| p.is_enabled && is_project(&p.owner_id));
        let oidc = guard
            .oidc_providers
            .values()
            .any(|p| p.is_enabled && is_project(&p.owner_id));
        Ok(saml || oidc)
    }

    async fn find_project_name(&self, project_id: &str) -> Result<Option<String>, AuthError> {
        let guard = self.inner.read();
        Ok(guard
            .project_names
            .get(&project_id.to_ascii_lowercase())
            .cloned())
    }

    async fn find_project_sign_in_rule(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectSignInRule>, AuthError> {
        let guard = self.inner.read();
        let project = project_id.to_ascii_lowercase();
        Ok(guard
            .project_teams
            .contains_key(&project)
            .then(|| ProjectSignInRule {
                required_provider_id: guard.required_providers.get(&project).cloned(),
            }))
    }

    async fn list_global_providers_kept_to_attached_projects(
        &self,
    ) -> Result<HashSet<String>, AuthError> {
        Ok(self.inner.read().kept_to_attached_projects.clone())
    }

    async fn list_global_saml_providers(&self) -> Result<Vec<SamlProviderConfig>, AuthError> {
        Ok(self
            .inner
            .read()
            .saml_providers
            .values()
            .filter(|p| p.owner_id.is_none() && p.is_enabled)
            .cloned()
            .collect())
    }

    async fn list_global_oidc_providers(&self) -> Result<Vec<OidcProviderConfig>, AuthError> {
        Ok(self
            .inner
            .read()
            .oidc_providers
            .values()
            .filter(|p| p.owner_id.is_none() && p.is_enabled)
            .cloned()
            .collect())
    }

    async fn list_scoped_saml_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<SamlProviderConfig>, AuthError> {
        Ok(self
            .inner
            .read()
            .saml_providers
            .values()
            .filter(|p| p.owner_id.as_deref() == Some(owner_id) && p.is_enabled)
            .cloned()
            .collect())
    }

    async fn list_scoped_oidc_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<OidcProviderConfig>, AuthError> {
        Ok(self
            .inner
            .read()
            .oidc_providers
            .values()
            .filter(|p| p.owner_id.as_deref() == Some(owner_id) && p.is_enabled)
            .cloned()
            .collect())
    }

    async fn find_saml_provider(&self, id: &str) -> Result<Option<SamlProviderConfig>, AuthError> {
        Ok(self.inner.read().saml_providers.get(id).cloned())
    }

    async fn find_oidc_provider(&self, id: &str) -> Result<Option<OidcProviderConfig>, AuthError> {
        Ok(self.inner.read().oidc_providers.get(id).cloned())
    }

    async fn find_oidc_name_claim(&self, id: &str) -> Result<Option<String>, AuthError> {
        Ok(self.inner.read().oidc_name_claims.get(id).cloned())
    }

    async fn get_project_sso_binding(
        &self,
        provider_id: &str,
        user_id: &str,
    ) -> Result<Option<String>, AuthError> {
        Ok(self
            .inner
            .read()
            .sso_bindings
            .get(&(provider_id.to_string(), user_id.to_string()))
            .cloned())
    }

    async fn bind_project_sso_identity(
        &self,
        provider_id: &str,
        user_id: &str,
        object_id: &str,
    ) -> Result<bool, AuthError> {
        let mut guard = self.inner.write();
        let key = (provider_id.to_string(), user_id.to_string());
        match guard.sso_bindings.get(&key) {
            Some(existing) => Ok(existing == object_id),
            None => {
                guard.sso_bindings.insert(key, object_id.to_string());
                Ok(true)
            }
        }
    }

    async fn has_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, AuthError> {
        Ok(self
            .inner
            .read()
            .sso_consents
            .contains(&(project_id.to_string(), user_id.to_string())))
    }

    async fn grant_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<(), AuthError> {
        self.inner
            .write()
            .sso_consents
            .insert((project_id.to_string(), user_id.to_string()));
        Ok(())
    }

    async fn valid_project_teams(&self, project_id: &str) -> Result<HashSet<String>, AuthError> {
        Ok(self
            .inner
            .read()
            .project_teams
            .get(project_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn add_user_to_project_teams(
        &self,
        project_id: &str,
        user_id: &str,
        team_ids: &[String],
    ) -> Result<SsoTeamMembershipOutcome, AuthError> {
        let mut guard = self.inner.write();
        let valid_teams = guard
            .project_teams
            .get(project_id)
            .cloned()
            .unwrap_or_default();
        let filtered = crate::saml::filter_project_teams(team_ids, &valid_teams);
        if filtered.is_empty() {
            return Ok(SsoTeamMembershipOutcome::NoTeams);
        }
        let limit = guard.project_seat_limits.get(project_id).copied();
        let members = guard
            .project_members
            .entry(project_id.to_string())
            .or_default();
        if !members.contains(user_id) {
            if let Some(max_seats) = limit.filter(|&l| l > 0) {
                if members.len() >= max_seats {
                    return Ok(SsoTeamMembershipOutcome::NoRoom);
                }
            }
            members.insert(user_id.to_string());
        }
        Ok(SsoTeamMembershipOutcome::Added)
    }

    async fn has_any_membership(&self, user_id: &str) -> Result<bool, AuthError> {
        let guard = self.inner.read();
        if guard.project_members.values().any(|m| m.contains(user_id)) {
            return Ok(true);
        }
        let user_email = guard
            .users
            .get(user_id)
            .map(|u| u.email.to_ascii_lowercase());
        Ok(guard.invitations.values().any(|inv| {
            user_email
                .as_deref()
                .is_some_and(|e| inv.email.eq_ignore_ascii_case(e))
        }))
    }

    async fn has_any_project_membership(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, AuthError> {
        let guard = self.inner.read();
        if guard
            .project_members
            .get(project_id)
            .is_some_and(|m| m.contains(user_id))
        {
            return Ok(true);
        }
        let user_email = guard
            .users
            .get(user_id)
            .map(|u| u.email.to_ascii_lowercase());
        let has_inv = guard.invitations.values().any(|inv| {
            inv.project_id == project_id
                && user_email
                    .as_deref()
                    .is_some_and(|e| inv.email.eq_ignore_ascii_case(e))
        });
        Ok(has_inv)
    }

    async fn accept_pending_project_invitations(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, AuthError> {
        let mut guard = self.inner.write();
        let user_email = guard
            .users
            .get(user_id)
            .map(|u| u.email.to_ascii_lowercase());
        let mut accepted = 0usize;
        for inv in guard.invitations.values_mut() {
            let matches_user = user_email
                .as_deref()
                .is_some_and(|e| inv.email.eq_ignore_ascii_case(e));
            if inv.project_id == project_id && !inv.accepted && matches_user {
                inv.accepted = true;
                accepted += 1;
            }
        }
        if accepted > 0 {
            guard
                .project_members
                .entry(project_id.to_string())
                .or_default()
                .insert(user_id.to_string());
        }
        Ok(accepted)
    }

    async fn user_projects(&self, user_id: &str) -> Result<HashSet<String>, AuthError> {
        Ok(self
            .inner
            .read()
            .project_members
            .iter()
            .filter_map(|(pid, members)| {
                if members.contains(user_id) {
                    Some(pid.clone())
                } else {
                    None
                }
            })
            .collect())
    }

    async fn find_reseller(&self, reseller_id: &str) -> Result<Option<ResellerRecord>, AuthError> {
        Ok(self.inner.read().resellers.get(reseller_id).cloned())
    }

    async fn find_private_resource(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceConfig>, AuthError> {
        Ok(self
            .inner
            .read()
            .private_resources
            .get(&(kind, resource_id.to_string()))
            .filter(|d| !d.is_archived)
            .map(|d| d.config.clone()))
    }

    async fn find_private_resource_details(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceDetails>, AuthError> {
        Ok(self
            .inner
            .read()
            .private_resources
            .get(&(kind, resource_id.to_string()))
            .cloned())
    }

    async fn find_private_user_by_email(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        email: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let target = email.trim().to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .private_users
            .values()
            .find(|u| u.kind == kind && u.resource_id == resource_id && u.email == target)
            .cloned())
    }

    async fn find_private_user_by_id(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let inner = self.inner.read();
        let user = inner.private_users.get(user_id).filter(|u| u.kind == kind);
        Ok(user.cloned())
    }

    async fn find_private_user_by_reset_token(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        Ok(self
            .inner
            .read()
            .private_users
            .values()
            .find(|u| {
                u.kind == kind
                    && u.resource_id.eq_ignore_ascii_case(resource_id)
                    && u.reset_password_token.as_deref() == Some(token_hash)
            })
            .cloned())
    }

    async fn consume_private_user_magic_link(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let mut inner = self.inner.write();
        let user = inner.private_users.values_mut().find(|u| {
            u.kind == kind
                && u.resource_id.eq_ignore_ascii_case(resource_id)
                && u.magic_link_token.as_deref() == Some(token_hash)
                && u.magic_link_expires_at.is_some_and(|at| at > now)
        });
        Ok(user.map(|user| {
            user.magic_link_token = None;
            user.magic_link_expires_at = None;
            user.clone()
        }))
    }

    async fn upsert_private_user(
        &self,
        mut user: PrivateUserRecord,
    ) -> Result<PrivateUserRecord, AuthError> {
        user.email = user.email.trim().to_ascii_lowercase();
        self.inner
            .write()
            .private_users
            .insert(user.id.clone(), user.clone());
        Ok(user)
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
        let mut inner = self.inner.write();
        if inner.is_account_store_down {
            let refusal = "The password could not be stored again.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        let user = inner.private_users.get_mut(user_id).filter(|user| {
            user.kind == kind
                && user.password_hash == stored_hash
                && user.password_salt.as_deref() == stored_salt
        });
        if let Some(user) = user {
            user.password_hash = hash.to_string();
            user.password_salt = Some(salt.to_string());
        }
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
        let now = Utc::now();
        let rec = PrivateSessionRecord {
            id: Uuid::new_v4().to_string(),
            kind,
            resource_id: resource_id.to_string(),
            user_id: user_id.to_string(),
            refresh_token: generate_opaque_token(),
            created_at: now,
            expires_at: now + ChronoDuration::days(30),
            is_revoked: false,
            sso_binding,
        };
        self.inner
            .write()
            .private_sessions
            .insert(rec.id.clone(), rec.clone());
        Ok(rec)
    }

    async fn find_live_private_session(
        &self,
        kind: PrivateResourceKind,
        refresh_token: &str,
    ) -> Result<Option<PrivateSessionRecord>, AuthError> {
        let mut inner = self.inner.write();
        let found_id = inner
            .private_sessions
            .values()
            .find(|s| s.kind == kind && !s.is_revoked && s.refresh_token == refresh_token)
            .map(|s| s.id.clone());
        let Some(id) = found_id else {
            return Ok(None);
        };
        let valid = inner
            .private_sessions
            .get(&id)
            .is_some_and(|s| Self::is_private_session_sso_valid(&inner, s));
        if !valid {
            if let Some(session) = inner.private_sessions.get_mut(&id) {
                session.is_revoked = true;
            }
            inner.private_session_end_reasons.insert(
                id,
                "SSO provider disabled, ended, or SSO required".to_string(),
            );
            return Ok(None);
        }
        Ok(inner.private_sessions.get(&id).cloned())
    }

    async fn renew_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
    ) -> Result<Option<PrivateSessionRecord>, AuthError> {
        let mut inner = self.inner.write();
        let valid = inner
            .private_sessions
            .get(session_id)
            .filter(|s| s.kind == kind && !s.is_revoked)
            .is_some_and(|s| Self::is_private_session_sso_valid(&inner, s));
        if !valid {
            if let Some(session) = inner
                .private_sessions
                .get_mut(session_id)
                .filter(|s| s.kind == kind && !s.is_revoked)
            {
                session.is_revoked = true;
                inner.private_session_end_reasons.insert(
                    session_id.to_string(),
                    "SSO provider disabled, ended, or SSO required".to_string(),
                );
            }
            return Ok(None);
        }
        let live = inner
            .private_sessions
            .get_mut(session_id)
            .filter(|s| s.kind == kind && !s.is_revoked);
        Ok(live.map(|session| {
            session.refresh_token = generate_opaque_token();
            session.expires_at = Utc::now() + ChronoDuration::days(30);
            session.clone()
        }))
    }

    async fn end_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        reason: &str,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        if inner
            .private_sessions
            .get_mut(session_id)
            .filter(|s| s.kind == kind)
            .map(|s| s.is_revoked = true)
            .is_some()
        {
            inner
                .private_session_end_reasons
                .insert(session_id.to_string(), reason.to_string());
        }
        Ok(())
    }

    async fn revoke_all_private_sessions(
        &self,
        kind: PrivateResourceKind,
        private_user_id: &str,
        reason: &str,
    ) -> Result<usize, AuthError> {
        let mut inner = self.inner.write();
        let mut revoked_ids = Vec::new();
        for session in inner.private_sessions.values_mut() {
            if session.kind == kind && session.user_id == private_user_id && !session.is_revoked {
                session.is_revoked = true;
                revoked_ids.push(session.id.clone());
            }
        }
        let count = revoked_ids.len();
        for id in revoked_ids {
            inner
                .private_session_end_reasons
                .insert(id, reason.to_string());
        }
        Ok(count)
    }

    async fn revoke_private_session(&self, session_id: &str) -> Result<bool, AuthError> {
        let mut inner = self.inner.write();
        if inner.is_session_revocation_down {
            return Err(AuthError::ServiceUnavailable(
                "The session could not be revoked.".to_string(),
            ));
        }
        let session = inner.private_sessions.get_mut(session_id);
        let Some(session) = session.filter(|session| !session.is_revoked) else {
            return Ok(false);
        };
        session.is_revoked = true;
        Ok(true)
    }
}
