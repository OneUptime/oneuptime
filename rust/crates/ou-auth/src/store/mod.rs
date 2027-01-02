//! Pluggable `IdentityStore` async trait and in-memory test implementation
//! (`InMemoryIdentityStore`) for end-to-end Identity, Session, SSO/OIDC, Passkey,
//! and StatusPage/Dashboard/Form Private User routes.

#[cfg(any(test, feature = "testing"))]
mod in_memory;
#[cfg(any(test, feature = "testing"))]
mod in_memory_store;
mod trait_def;

#[cfg(any(test, feature = "testing"))]
pub use in_memory::InMemoryIdentityStore;
pub use trait_def::{IdentityStore, SessionRenewal};

use crate::attribution::SignUpAttribution;
use crate::identity_provider_sign_out::{is_usable_saml_sign_out_value, OidcSessionSignIn};
use crate::passkeys::StoredWebAuthnCredential;
use crate::request_origin::{EmailReader, RequestDeviceInfo, RequestOrigin, SessionSignIn};
use crate::saml::{GlobalSsoAttachment, SamlNameId, SamlSigningKey, SsoTeamMembershipOutcome};
use crate::sso_hooks::{DEFAULT_OIDC_EMAIL_CLAIM, DEFAULT_OIDC_SCOPES};
use crate::AuthError;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::js;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

/// What a simulated outage answers a count of backup codes with.
#[cfg(any(test, feature = "testing"))]
pub const BACKUP_CODES_UNCOUNTED: &str = "The backup codes could not be counted.";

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

/// A provider as a page that offers it lists it: nothing of how it is set up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedProvider {
    /// Its ID.
    pub id: String,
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
#[cfg(any(test, feature = "testing"))]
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
    /// The language its person reads (`language`), if they chose one.
    #[serde(default)]
    pub language: Option<String>,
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

/// A password as an account, or a private page's reader, has it stored.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredPassword {
    /// Its hash; empty where there is no password.
    pub hash: String,
    /// The salt of that hash.
    pub salt: Option<String>,
}

/// A password hash is not printed.
impl std::fmt::Debug for StoredPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredPassword").finish_non_exhaustive()
    }
}

/// What a sign-in is refused with that began with a password, or by a link, which a new password
/// has ended since.
pub(crate) fn password_changed_meanwhile() -> AuthError {
    let told = "Your password was changed while you were signing in. Sign in again.";
    AuthError::BadData(told.to_string())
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

impl UserRecord {
    /// Its password, as it was when this was read.
    pub(crate) fn stored_password(&self) -> StoredPassword {
        StoredPassword {
            hash: self.password_hash.clone(),
            salt: self.password_salt.clone(),
        }
    }

    /// Whether somebody chose its password, rather than OneUptime, whose nobody knows.
    pub(crate) fn has_chosen_password(&self) -> bool {
        !self.password_hash.is_empty() && !self.is_password_generated
    }

    /// Whether its address counts as verified from the start although nobody has proved it
    /// ([`IdentityStore::is_address_unproved`]), as the account of a sign-up does on a server
    /// that cannot email it a link. Not the first admin's, who had the server's setup token.
    pub(crate) fn starts_with_unproved_address(&self) -> bool {
        self.is_email_verified && self.has_chosen_password() && !self.is_master_admin
    }

    /// How its person reads a time in an email that is written in English.
    pub fn email_reader(&self) -> EmailReader<'_> {
        EmailReader {
            timezone: self.timezone.as_deref(),
            clock_format: self.clock_format.as_deref(),
            language: None,
        }
    }
}

/// An account that moved to the address its person asked for
/// ([`IdentityStore::confirm_user_email_change`]), with what the address it
/// left is told of it.
#[derive(Debug, Clone)]
pub struct ConfirmedEmailChange {
    /// The address it left.
    pub previous_email: String,
    /// The account as it is now.
    pub user: UserRecord,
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

/// When a session signed in, when its person was last active, and when its
/// refresh token expires: what tests of sessions that have lasted move.
#[cfg(any(test, feature = "testing"))]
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
    /// The account's password as the sign-in read it, when a new one is to end the sign-in too:
    /// once the account has another, no session is made.
    pub password_read: Option<StoredPassword>,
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
    /// The assertion's `<NameID>`, with its format and qualifiers: the provider compares them all
    /// with the name a sign-out request gives.
    pub name_id: SamlNameId,
    /// The assertion's `SessionIndex`, when it had one.
    pub session_index: Option<String>,
}

impl SamlSessionSignIn {
    /// What a session keeps of an assertion (Node's `forSamlSignIn`), or `None` when no sign-out
    /// request can carry its Name ID. Another value that none can is left out.
    pub fn read(
        provider_type: &str,
        provider_id: &str,
        name_id: SamlNameId,
        session_index: Option<String>,
    ) -> Option<Self> {
        let usable =
            |value: Option<String>| value.filter(|value| is_usable_saml_sign_out_value(value));
        Some(Self {
            provider_type: provider_type.to_string(),
            provider_id: provider_id.to_string(),
            name_id: SamlNameId {
                value: usable(Some(name_id.value))?,
                format: usable(name_id.format),
                name_qualifier: usable(name_id.name_qualifier),
                sp_name_qualifier: usable(name_id.sp_name_qualifier),
            },
            session_index: usable(session_index),
        })
    }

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
        from_provider && self.name_id.value == name_id && names_session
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
    /// Configured XML-DSig signature method (`RSA-SHA256`, `RSA-SHA384`, `RSA-SHA512`, or legacy `RSA-SHA1`).
    #[serde(default)]
    pub signature_method: Option<String>,
    /// Configured XML-DSig digest method (`SHA256`, `SHA384`, `SHA512`, or legacy `SHA1`).
    #[serde(default)]
    pub digest_method: Option<String>,
    /// Default teams to join (Project SSO).
    pub default_team_ids: Vec<String>,
    /// Disable sign-up via this Global SSO provider.
    pub disable_sign_up_with_sso: bool,
    /// Global SSO attached projects.
    pub global_attachments: Vec<GlobalSsoAttachment>,
}

impl SamlProviderConfig {
    /// What this SAML provider may sign with.
    pub fn algorithm_policy(&self) -> crate::xml_dsig::XmlDsigAlgorithmPolicy {
        crate::xml_dsig::XmlDsigAlgorithmPolicy::of_a_saved_provider()
    }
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
    /// Its scopes as they are saved, maybe empty: a sign-in asks for `asked_scopes`.
    pub scopes: String,
    /// The claim of the email address as it is saved, maybe empty: a sign-in reads
    /// `email_claim_name`.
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

impl OidcProviderConfig {
    /// The scopes a sign-in asks the provider for.
    pub(crate) fn asked_scopes(&self) -> &str {
        usual_when_empty(&self.scopes, DEFAULT_OIDC_SCOPES)
    }

    /// The claim that holds a person's email address.
    pub(crate) fn email_claim_name(&self) -> &str {
        usual_when_empty(&self.email_claim, DEFAULT_OIDC_EMAIL_CLAIM)
    }
}

/// What a provider's `setting` stands for: left empty, for its `usual` value, which its form shows
/// in its place.
fn usual_when_empty<'a>(setting: &'a str, usual: &'a str) -> &'a str {
    match js::trim(setting) {
        "" => usual,
        setting => setting,
    }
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
    /// `Dashboard.isArchived`), or a form nobody has a reason to sign in to: it takes no
    /// submissions (`!isEnabled`), and has no follow-ups to the requests it took.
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

impl PrivateUserRecord {
    /// Their password, as it was when this was read.
    pub(crate) fn stored_password(&self) -> StoredPassword {
        StoredPassword {
            hash: self.password_hash.clone(),
            salt: self.password_salt.clone(),
        }
    }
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

/// The links a private user is emailed. Of each sort the newest works, until it is used, runs
/// out or a new password is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateUserLink {
    /// Sets a new password (`resetPasswordToken`).
    ResetPassword,
    /// Signs in (`magicLinkToken`): a status page's reader only.
    SignIn,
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

/// From where somebody uses a private status page, dashboard or form, as their session keeps it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrivateSessionClient {
    /// Resolved client IP address.
    pub ip_address: Option<String>,
    /// Raw `User-Agent` header.
    pub user_agent: Option<String>,
    /// Explicit device metadata extracted from headers/body.
    pub device: RequestDeviceInfo,
}

/// Full input for creating the session of a private status page's, dashboard's or form's user:
/// who signed in, how and from where (Node's `CreateSessionOptions`).
#[derive(Debug, Clone)]
pub struct CreatePrivateSessionInput {
    /// Resource kind.
    pub kind: PrivateResourceKind,
    /// Resource UUID.
    pub resource_id: String,
    /// Private user UUID.
    pub user_id: String,
    /// The SAML or OpenID Connect provider that signed them in, when one did.
    pub sso_binding: Option<PrivateSsoBinding>,
    /// How they signed in (`additionalInfo`).
    pub sign_in: Option<SessionSignIn>,
    /// Request origin (`signInDevice` / `signInLocation` in `additionalInfo`).
    pub origin: Option<RequestOrigin>,
    /// The address, browser and device they signed in with.
    pub client: PrivateSessionClient,
    /// Their password as the sign-in read it ([`CreateSessionInput::password_read`]).
    pub password_read: Option<StoredPassword>,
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
