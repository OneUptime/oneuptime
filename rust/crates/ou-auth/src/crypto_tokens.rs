//! Cryptographic token signing, password hashing, strict purpose-bound HS256 JWTs,
//! exact OneUptime cookie definitions, `CredentialGuard`, `MasterAdminTwoFactorRequirement`,
//! TOTP (RFC 6238), and backup code verification.

use crate::{AuthError, HttpProtocol};
use chrono::{DateTime, Utc};
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use percent_encoding::percent_decode_str;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha1::Sha1;
use sha2::Sha256;
use std::collections::{BTreeMap, HashSet};
use subtle::ConstantTimeEq;

// ============================================================================
// 1. TokenSigningKey
// ============================================================================

/// 256-bit (32-byte) key represented as 64 lowercase hex characters.
const INSTALLATION_KEY_BYTES: usize = 32;

/// Key used to sign OneUptime's own tokens (JWTs, confirmation tokens, OIDC state cookies).
///
/// Uses operator-set `ENCRYPTION_SECRET` when it is not unset or a shipped placeholder
/// (`"secret"`, `"please-change-this-to-random-value"`). Otherwise uses a loaded or
/// freshly generated 64-lowercase-hex installation key.
#[derive(Clone)]
pub struct TokenSigningKey {
    operator_secret: Option<String>,
    installation_key: Option<String>,
    process_key: String,
}

impl std::fmt::Debug for TokenSigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenSigningKey")
            .field(
                "is_encryption_secret_used",
                &self.is_encryption_secret_used(),
            )
            .field(
                "is_installation_key_loaded",
                &self.is_installation_key_loaded(),
            )
            .finish()
    }
}

impl TokenSigningKey {
    /// Constructs a `TokenSigningKey` from an optional `ENCRYPTION_SECRET`.
    pub fn from_encryption_secret(secret: Option<&str>) -> Self {
        let operator_secret = if ou_crypto::is_encryption_secret_insecure(secret) {
            None
        } else {
            secret.map(ToString::to_string)
        };
        Self {
            operator_secret,
            installation_key: None,
            process_key: Self::generate_installation_key(),
        }
    }

    /// Generates 256 bits of CSPRNG entropy encoded as 64 lowercase hex characters.
    pub fn generate_installation_key() -> String {
        let mut buf = [0u8; INSTALLATION_KEY_BYTES];
        rand::rngs::OsRng.fill_bytes(&mut buf);
        hex::encode(buf)
    }

    /// Returns `true` if `key` is exactly 64 lowercase ASCII hexadecimal characters.
    pub fn is_well_formed_installation_key(key: &str) -> bool {
        key.len() == INSTALLATION_KEY_BYTES * 2
            && key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    /// Loads a persisted 64-hex installation key (used when `ENCRYPTION_SECRET` is a placeholder).
    pub fn use_installation_key(&mut self, key: impl Into<String>) -> Result<(), AuthError> {
        let k = key.into();
        if !Self::is_well_formed_installation_key(&k) {
            return Err(AuthError::BadData(
                "The stored token signing key is not 64 hexadecimal characters, so OneUptime will not sign with it."
                    .to_string(),
            ));
        }
        self.installation_key = Some(k);
        Ok(())
    }

    /// Whether the operator's `ENCRYPTION_SECRET` is active as the signing key.
    pub fn is_encryption_secret_used(&self) -> bool {
        self.operator_secret.is_some()
    }

    /// Whether an installation key has been explicitly loaded.
    pub fn is_installation_key_loaded(&self) -> bool {
        self.installation_key.is_some()
    }

    /// Returns the active signing key material.
    pub fn active_key(&self) -> &str {
        if let Some(ref sec) = self.operator_secret {
            return sec;
        }
        if let Some(ref inst) = self.installation_key {
            return inst;
        }
        &self.process_key
    }

    /// Derives a purpose-bound 32-byte key: `HMAC-SHA256(key = active_key, message = label)`.
    pub fn derive_key(&self, label: &str) -> [u8; 32] {
        ou_crypto::derive_purpose_key(self.active_key(), label)
    }
}

// ============================================================================
// 2. PasswordHash (scrypt + HMAC-SHA256 pepper + rotation + anti-enumeration)
// ============================================================================

/// Current scrypt prefix written for new password hashes.
pub const PASSWORD_HASH_CURRENT_PREFIX: &str = "scrypt$N=16384,r=8,p=1$";

/// Outcome of verifying a password with rotation support.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordVerifyOutcome {
    /// Whether the password matched either current or previous secret.
    pub matched: bool,
    /// Whether the match came from `ENCRYPTION_SECRET_PREVIOUS` (caller should re-hash).
    pub matched_previous_secret: bool,
    /// Whether the stored hash should be upgraded to current scrypt parameters or current secret.
    pub needs_upgrade: bool,
}

/// Password hashing, legacy fallback, key rotation, and anti-enumeration helpers.
#[derive(Debug, Clone, Copy)]
pub struct PasswordHash;

impl PasswordHash {
    /// Generates a random 64-lowercase-hex-char salt (32 CSPRNG bytes).
    pub fn generate_salt() -> String {
        ou_crypto::generate_password_salt()
    }

    /// Parses a stored scrypt hash with strict parameter ceilings (`N <= 2^20`, `r <= 32`, `p <= 16`).
    pub fn parse(stored: &str) -> Option<ou_crypto::ParsedScryptHash> {
        ou_crypto::parse_scrypt_hash(stored)
    }

    /// Hashes `plain` with `salt` and `encryption_secret` pepper into
    /// `scrypt$N=16384,r=8,p=1$<64 hex>`.
    pub fn hash(plain: &str, salt: &str, encryption_secret: &str) -> Result<String, AuthError> {
        ou_crypto::hash_password(plain, salt, encryption_secret).map_err(AuthError::from)
    }

    /// Returns `true` if `stored` is non-empty and not using the current scrypt prefix.
    pub fn needs_upgrade(stored: &str) -> bool {
        if stored.is_empty() {
            return false;
        }
        ou_crypto::password_needs_upgrade(stored)
    }

    /// Legacy salted SHA-256 (`SHA256("v2:<salt>:<secret>:<value>")`).
    pub fn legacy_hash_v2(plain: &str, secret: &str, salt: &str) -> String {
        ou_crypto::legacy_hash_v2(plain, secret, salt)
    }

    /// Legacy bare SHA-256 (`SHA256("<secret><value>")`).
    pub fn legacy_hash_bare(plain: &str, secret: &str) -> String {
        ou_crypto::legacy_hash_bare(plain, secret)
    }

    /// Constant-time string comparison (SHA-256 hashed fixed-length compare via `subtle`).
    pub fn timing_safe_equal(a: &str, b: &str) -> bool {
        ou_crypto::timing_safe_equal(a, b)
    }

    /// Verifies `plain` against `stored` using `secret`.
    ///
    /// For legacy SHA-256 hashes, also spends a dummy scrypt derivation so timing matches
    /// scrypt verification (anti-enumeration parity with `PasswordHash.ts`).
    pub fn verify(
        plain: &str,
        stored: &str,
        salt: Option<&str>,
        secret: &str,
    ) -> Result<bool, AuthError> {
        if plain.is_empty() || stored.is_empty() {
            return Ok(false);
        }
        let is_scrypt = Self::parse(stored).is_some();
        let matched = ou_crypto::verify_password(plain, stored, salt, secret)?;
        if !is_scrypt {
            Self::spend_single_derivation(plain, secret)?;
        }
        Ok(matched)
    }

    /// Verifies `plain` against `current_secret`, falling back to `previous_secret` when set.
    pub fn verify_with_rotation(
        plain: &str,
        stored: &str,
        salt: Option<&str>,
        current_secret: &str,
        previous_secret: Option<&str>,
    ) -> Result<PasswordVerifyOutcome, AuthError> {
        if Self::verify(plain, stored, salt, current_secret)? {
            return Ok(PasswordVerifyOutcome {
                matched: true,
                matched_previous_secret: false,
                needs_upgrade: Self::needs_upgrade(stored),
            });
        }
        if let Some(prev) = previous_secret.filter(|p| !p.is_empty() && *p != current_secret) {
            if Self::verify(plain, stored, salt, prev)? {
                return Ok(PasswordVerifyOutcome {
                    matched: true,
                    matched_previous_secret: true,
                    needs_upgrade: true,
                });
            }
        }
        Ok(PasswordVerifyOutcome {
            matched: false,
            matched_previous_secret: false,
            needs_upgrade: false,
        })
    }

    /// Anti-enumeration dummy work for sign-ins with no account or no password set:
    /// spends 1 scrypt derivation (or 2 while `ENCRYPTION_SECRET_PREVIOUS` is active).
    pub fn spend_verification_time(
        plain: &str,
        current_secret: &str,
        previous_secret: Option<&str>,
    ) -> Result<(), AuthError> {
        if plain.is_empty() {
            return Ok(());
        }
        Self::spend_single_derivation(plain, current_secret)?;
        if previous_secret
            .filter(|p| !p.is_empty() && *p != current_secret)
            .is_some()
        {
            Self::spend_single_derivation(plain, current_secret)?;
        }
        Ok(())
    }

    fn spend_single_derivation(plain: &str, secret: &str) -> Result<(), AuthError> {
        let salt = Self::generate_salt();
        let _ = ou_crypto::hash_password(plain, &salt, secret)?;
        Ok(())
    }
}

// ============================================================================
// 3. JsonWebToken & Strict JsonWebTokenPurpose Enforcement
// ============================================================================

/// Default / maximum access token lifetime in seconds (15 minutes).
pub const DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS: i64 = 15 * 60;

/// Legacy rolling-upgrade max access token lifetime in seconds (15 minutes).
pub const EARLIER_RELEASE_ACCESS_TOKEN_LIFETIME_SECONDS: i64 = 15 * 60;

/// Default SSO sign-in proof lifetime in seconds (30 days).
pub const SSO_SIGN_IN_LIFETIME_SECONDS: i64 = 30 * 24 * 60 * 60;

/// Exact wire message when a JWT is rejected.
pub const INVALID_TOKEN_MESSAGE: &str = "AccessToken is invalid or expired";

/// Valid `ssoProviderType` values accepted on SSO tokens (including rolling-upgrade tolerance).
pub const VALID_SSO_PROVIDER_TYPES: &[&str] = &[
    "ProjectSSO",
    "GlobalSSO",
    "ProjectOIDC",
    "GlobalOIDC",
    "StatusPageSSO",
    "StatusPageOIDC",
    "DashboardSSO",
    "DashboardOIDC",
    "FormSSO",
    "FormOIDC",
];

/// Strict purpose claim embedded in every OneUptime JWT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum JsonWebTokenPurpose {
    /// Dashboard user session access token (`"user-session"`).
    #[serde(rename = "user-session")]
    UserSession,
    /// Browser sign-out cookie token (`"user-session-sign-out"`).
    #[serde(rename = "user-session-sign-out")]
    UserSessionSignOut,
    /// Project or Global SSO sign-in proof (`"sso-sign-in"`).
    #[serde(rename = "sso-sign-in")]
    SsoSignIn,
    /// Status page private user access token (`"status-page-session"`).
    #[serde(rename = "status-page-session")]
    StatusPageSession,
    /// Status page private user sign-out cookie token (`"status-page-session-sign-out"`).
    #[serde(rename = "status-page-session-sign-out")]
    StatusPageSessionSignOut,
    /// Dashboard private user access token (`"dashboard-private-user-session"`).
    #[serde(rename = "dashboard-private-user-session")]
    DashboardPrivateUserSession,
    /// Dashboard private user sign-out cookie token (`"dashboard-private-user-session-sign-out"`).
    #[serde(rename = "dashboard-private-user-session-sign-out")]
    DashboardPrivateUserSessionSignOut,
    /// Form private user access token (`"form-private-user-session"`).
    #[serde(rename = "form-private-user-session")]
    FormPrivateUserSession,
    /// Form private user sign-out cookie token (`"form-private-user-session-sign-out"`).
    #[serde(rename = "form-private-user-session-sign-out")]
    FormPrivateUserSessionSignOut,
    /// Reseller partner authentication token (`"reseller"`).
    #[serde(rename = "reseller")]
    Reseller,
    /// Project SSO new-account confirmation token (`"project-sso-confirmation"`).
    #[serde(rename = "project-sso-confirmation")]
    ProjectSsoConfirmation,
}

impl JsonWebTokenPurpose {
    /// Exact wire string written to the JWT `"purpose"` claim.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UserSession => "user-session",
            Self::UserSessionSignOut => "user-session-sign-out",
            Self::SsoSignIn => "sso-sign-in",
            Self::StatusPageSession => "status-page-session",
            Self::StatusPageSessionSignOut => "status-page-session-sign-out",
            Self::DashboardPrivateUserSession => "dashboard-private-user-session",
            Self::DashboardPrivateUserSessionSignOut => "dashboard-private-user-session-sign-out",
            Self::FormPrivateUserSession => "form-private-user-session",
            Self::FormPrivateUserSessionSignOut => "form-private-user-session-sign-out",
            Self::Reseller => "reseller",
            Self::ProjectSsoConfirmation => "project-sso-confirmation",
        }
    }
}

/// Options controlling JWT verification.
#[derive(Debug, Clone, Copy, Default)]
pub struct DecodeOptions {
    /// Accept an expired token (for `POST /identity/logout` ending its own session).
    pub accept_expired: bool,
    /// Explicit timestamp for deterministic verification in tests.
    pub now: Option<DateTime<Utc>>,
}

/// Claims for a dashboard user session access token (`JsonWebTokenPurpose::UserSession`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserSessionClaims {
    /// User UUID.
    pub user_id: String,
    /// User email address.
    pub email: String,
    /// Display name.
    pub name: String,
    /// Optional timezone string.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Whether this user is a master admin.
    pub is_master_admin: bool,
    /// Whether this was a global (non-project-SSO) login.
    pub is_global_login: bool,
    /// Active `UserSession` UUID.
    pub session_id: String,
    /// Optional sign-in timestamp in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_in_at: Option<i64>,
    /// Optional last-active timestamp in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_active_at: Option<i64>,
}

/// Claims for a session sign-out cookie (`JsonWebTokenPurpose::UserSessionSignOut`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSignOutClaims {
    /// User UUID.
    pub user_id: String,
    /// Session UUID.
    pub session_id: String,
}

/// Claims for an SSO sign-in proof (`JsonWebTokenPurpose::SsoSignIn`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SsoSignInClaims {
    /// User UUID.
    pub user_id: String,
    /// Optional project UUID (present for project SSO, absent for global SSO).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// User display name.
    pub name: String,
    /// User email.
    pub email: String,
    /// Always `false` on SSO tokens.
    pub is_master_admin: bool,
    /// Always `false` on SSO tokens.
    pub is_general_login: bool,
    /// SSO provider UUID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sso_provider_id: Option<String>,
    /// SSO provider type discriminator.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sso_provider_type: Option<String>,
}

/// Claims for a status page private user session (`JsonWebTokenPurpose::StatusPageSession`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageSessionClaims {
    /// Private user UUID.
    pub user_id: String,
    /// Private user email.
    pub email: String,
    /// Status page UUID.
    pub status_page_id: String,
    /// Session UUID.
    pub session_id: String,
}

/// Claims for a status page sign-out cookie (`JsonWebTokenPurpose::StatusPageSessionSignOut`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageSignOutClaims {
    /// Status page UUID.
    pub status_page_id: String,
    /// Private user UUID.
    pub user_id: String,
    /// Session UUID.
    pub session_id: String,
}

/// Claims for a dashboard private user session or sign-out cookie (no email/name PII).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardPrivateUserSessionClaims {
    /// Dashboard UUID.
    pub dashboard_id: String,
    /// Private user UUID.
    pub user_id: String,
    /// Session UUID.
    pub session_id: String,
}

/// Claims for a form private user session or sign-out cookie (no email/name PII).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormPrivateUserSessionClaims {
    /// Form UUID.
    pub form_id: String,
    /// Private user UUID.
    pub user_id: String,
    /// Session UUID.
    pub session_id: String,
}

/// Claims for a reseller API token (`JsonWebTokenPurpose::Reseller`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResellerClaims {
    /// Reseller UUID.
    pub reseller_id: String,
}

/// Claims for a hosted project-SSO new-account confirmation token (`JsonWebTokenPurpose::ProjectSsoConfirmation`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSsoConfirmationClaims {
    /// Email address asserted by the project IdP.
    pub email: String,
    /// Optional display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `"saml"` or `"oidc"`.
    pub kind: String,
    /// Project UUID.
    pub project_id: String,
    /// Provider UUID.
    pub provider_id: String,
}

/// Decoded HS256 JWT payload plus timestamps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedJwt {
    /// Verified JSON claims object.
    pub claims: Map<String, Value>,
    /// When it was issued: Node's `issuedAtMs` (`iat * 1000`, fraction and
    /// all) rounded up to a whole ms, if its `iat` is a number.
    pub issued_at_ms: Option<i64>,
    /// When it expires: Node's `getExpiresAtMs` (`exp * 1000`) rounded up to
    /// a whole ms, if its `exp` is a number.
    pub expires_at_ms: Option<i64>,
}

/// HS256 JWT signer & strict purpose-checking verifier backed by `TokenSigningKey`.
#[derive(Debug, Clone, Copy)]
pub struct JsonWebToken;

impl JsonWebToken {
    /// Signs an arbitrary JSON claim object with `purpose`, `iat`, and `exp`.
    pub fn sign_with_purpose(
        key: &TokenSigningKey,
        mut claims: Map<String, Value>,
        purpose: JsonWebTokenPurpose,
        expires_in_seconds: i64,
        now: Option<DateTime<Utc>>,
    ) -> Result<String, AuthError> {
        let now_ts = now.unwrap_or_else(Utc::now).timestamp();
        let ttl = expires_in_seconds.max(0);
        claims.insert(
            "purpose".to_string(),
            Value::String(purpose.as_str().to_string()),
        );
        claims.insert("iat".to_string(), Value::from(now_ts));
        claims.insert("exp".to_string(), Value::from(now_ts + ttl));
        ou_crypto::sign_hs256_jwt(&claims, key.active_key()).map_err(AuthError::from)
    }

    /// Signs a generic short-lived state/payload JWT (e.g. OIDC state cookie, master password cookie).
    pub fn sign_json_payload(
        key: &TokenSigningKey,
        mut payload: Map<String, Value>,
        expires_in_seconds: i64,
        now: Option<DateTime<Utc>>,
    ) -> Result<String, AuthError> {
        let now_ts = now.unwrap_or_else(Utc::now).timestamp();
        let ttl = expires_in_seconds.max(0);
        payload.insert("iat".to_string(), Value::from(now_ts));
        payload.insert("exp".to_string(), Value::from(now_ts + ttl));
        ou_crypto::sign_hs256_jwt(&payload, key.active_key()).map_err(AuthError::from)
    }

    /// Verifies and decodes a generic signed JSON payload (checking `exp` and `nbf`).
    pub fn decode_json_payload(
        key: &TokenSigningKey,
        token: &str,
        options: DecodeOptions,
    ) -> Result<Map<String, Value>, AuthError> {
        let claims: Map<String, Value> = ou_crypto::verify_hs256_jwt(token, key.active_key())
            .map_err(|_| AuthError::BadData(INVALID_TOKEN_MESSAGE.to_string()))?;
        Self::check_time_claims(&claims, options)?;
        Ok(claims)
    }

    /// Signs a dashboard user session access token (`user-session`, capped at 15 minutes).
    pub fn sign_user_login_token(
        key: &TokenSigningKey,
        claims: &UserSessionClaims,
        expires_in_seconds: i64,
        now: Option<DateTime<Utc>>,
    ) -> Result<String, AuthError> {
        let ttl = if expires_in_seconds > 0 {
            expires_in_seconds.min(DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS)
        } else {
            DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS
        };
        let obj = to_claim_map(claims)?;
        Self::sign_with_purpose(key, obj, JsonWebTokenPurpose::UserSession, ttl, now)
    }

    /// Signs a browser sign-out cookie token (`user-session-sign-out`).
    pub fn sign_session_sign_out_token(
        key: &TokenSigningKey,
        claims: &SessionSignOutClaims,
        expires_in_seconds: i64,
        now: Option<DateTime<Utc>>,
    ) -> Result<String, AuthError> {
        let obj = to_claim_map(claims)?;
        Self::sign_with_purpose(
            key,
            obj,
            JsonWebTokenPurpose::UserSessionSignOut,
            expires_in_seconds.max(0),
            now,
        )
    }

    /// Signs an SSO sign-in proof token (`sso-sign-in`, capped at 30 days).
    pub fn sign_sso_token(
        key: &TokenSigningKey,
        claims: &SsoSignInClaims,
        expires_in_seconds: Option<i64>,
        now: Option<DateTime<Utc>>,
    ) -> Result<String, AuthError> {
        let ttl = match expires_in_seconds {
            Some(s) if s > 0 => s.min(SSO_SIGN_IN_LIFETIME_SECONDS),
            _ => SSO_SIGN_IN_LIFETIME_SECONDS,
        };
        let obj = to_claim_map(claims)?;
        Self::sign_with_purpose(key, obj, JsonWebTokenPurpose::SsoSignIn, ttl, now)
    }

    /// Signs a status page private user session token (`status-page-session`).
    pub fn sign_status_page_session_token(
        key: &TokenSigningKey,
        claims: &StatusPageSessionClaims,
        expires_in_seconds: i64,
        now: Option<DateTime<Utc>>,
    ) -> Result<String, AuthError> {
        let ttl = if expires_in_seconds > 0 {
            expires_in_seconds.min(DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS)
        } else {
            DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS
        };
        let obj = to_claim_map(claims)?;
        Self::sign_with_purpose(key, obj, JsonWebTokenPurpose::StatusPageSession, ttl, now)
    }

    /// Signs a status page sign-out cookie token (`status-page-session-sign-out`).
    pub fn sign_status_page_sign_out_token(
        key: &TokenSigningKey,
        claims: &StatusPageSignOutClaims,
        expires_in_seconds: i64,
        now: Option<DateTime<Utc>>,
    ) -> Result<String, AuthError> {
        let obj = to_claim_map(claims)?;
        Self::sign_with_purpose(
            key,
            obj,
            JsonWebTokenPurpose::StatusPageSessionSignOut,
            expires_in_seconds.max(0),
            now,
        )
    }

    /// Signs a dashboard private user access or sign-out token.
    pub fn sign_dashboard_private_user_token(
        key: &TokenSigningKey,
        claims: &DashboardPrivateUserSessionClaims,
        purpose: JsonWebTokenPurpose,
        expires_in_seconds: i64,
        now: Option<DateTime<Utc>>,
    ) -> Result<String, AuthError> {
        if !matches!(
            purpose,
            JsonWebTokenPurpose::DashboardPrivateUserSession
                | JsonWebTokenPurpose::DashboardPrivateUserSessionSignOut
        ) {
            return Err(AuthError::BadData(
                "Invalid purpose for dashboard private user token.".to_string(),
            ));
        }
        let ttl = if purpose == JsonWebTokenPurpose::DashboardPrivateUserSession {
            if expires_in_seconds > 0 {
                expires_in_seconds.min(DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS)
            } else {
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS
            }
        } else {
            expires_in_seconds.max(0)
        };
        let obj = to_claim_map(claims)?;
        Self::sign_with_purpose(key, obj, purpose, ttl, now)
    }

    /// Signs a form private user access or sign-out token.
    pub fn sign_form_private_user_token(
        key: &TokenSigningKey,
        claims: &FormPrivateUserSessionClaims,
        purpose: JsonWebTokenPurpose,
        expires_in_seconds: i64,
        now: Option<DateTime<Utc>>,
    ) -> Result<String, AuthError> {
        if !matches!(
            purpose,
            JsonWebTokenPurpose::FormPrivateUserSession
                | JsonWebTokenPurpose::FormPrivateUserSessionSignOut
        ) {
            return Err(AuthError::BadData(
                "Invalid purpose for form private user token.".to_string(),
            ));
        }
        let ttl = if purpose == JsonWebTokenPurpose::FormPrivateUserSession {
            if expires_in_seconds > 0 {
                expires_in_seconds.min(DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS)
            } else {
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS
            }
        } else {
            expires_in_seconds.max(0)
        };
        let obj = to_claim_map(claims)?;
        Self::sign_with_purpose(key, obj, purpose, ttl, now)
    }

    /// Signs a reseller token (`reseller`).
    pub fn sign_reseller_token(
        key: &TokenSigningKey,
        claims: &ResellerClaims,
        expires_in_seconds: i64,
        now: Option<DateTime<Utc>>,
    ) -> Result<String, AuthError> {
        let obj = to_claim_map(claims)?;
        Self::sign_with_purpose(
            key,
            obj,
            JsonWebTokenPurpose::Reseller,
            expires_in_seconds.max(60),
            now,
        )
    }

    /// Signs a project SSO new-account confirmation token (`project-sso-confirmation`, 24h default).
    pub fn sign_project_sso_confirmation_token(
        key: &TokenSigningKey,
        claims: &ProjectSsoConfirmationClaims,
        expires_in_seconds: i64,
        now: Option<DateTime<Utc>>,
    ) -> Result<String, AuthError> {
        let obj = to_claim_map(claims)?;
        Self::sign_with_purpose(
            key,
            obj,
            JsonWebTokenPurpose::ProjectSsoConfirmation,
            expires_in_seconds.max(60),
            now,
        )
    }

    /// Verifies HS256 signature, expiration, and strict `purpose` enforcement (with narrow
    /// rolling-upgrade legacy tolerance for `UserSession <= 15m`, `SsoSignIn`, `StatusPageSession`).
    pub fn verify_for_purpose(
        key: &TokenSigningKey,
        token: &str,
        expected_purpose: JsonWebTokenPurpose,
        options: DecodeOptions,
    ) -> Result<DecodedJwt, AuthError> {
        let claims = Self::decode_json_payload(key, token, options)?;
        if !Self::is_for(&claims, expected_purpose) {
            return Err(AuthError::BadData(INVALID_TOKEN_MESSAGE.to_string()));
        }
        let issued_at_ms = time_claim(&claims, "iat").map(whole_ms);
        let expires_at_ms = time_claim(&claims, "exp").map(whole_ms);
        Ok(DecodedJwt {
            claims,
            issued_at_ms,
            expires_at_ms,
        })
    }

    /// Typed decode helper that verifies purpose and deserializes `T`.
    pub fn decode_typed<T: for<'de> Deserialize<'de>>(
        key: &TokenSigningKey,
        token: &str,
        expected_purpose: JsonWebTokenPurpose,
        options: DecodeOptions,
    ) -> Result<T, AuthError> {
        let decoded = Self::verify_for_purpose(key, token, expected_purpose, options)?;
        serde_json::from_value(Value::Object(decoded.claims))
            .map_err(|_| AuthError::BadData(INVALID_TOKEN_MESSAGE.to_string()))
    }

    /// Exact parity with `JSONWebToken.isFor` in `packages/Common/Server/Utils/JsonWebToken.ts`.
    pub fn is_for(claims: &Map<String, Value>, purpose: JsonWebTokenPurpose) -> bool {
        let claimed_purpose = claims.get("purpose").and_then(Value::as_str);
        let has_purpose_claim = claims.contains_key("purpose");
        let names_status_page = is_truthy(claims.get("statusPageId"));
        let names_session = is_truthy(claims.get("sessionId"));
        let names_sso_provider =
            is_truthy(claims.get("ssoProviderType")) || is_truthy(claims.get("ssoProviderId"));

        match purpose {
            JsonWebTokenPurpose::UserSession => {
                if names_status_page
                    || names_sso_provider
                    || !is_uuid_claim(claims.get("userId"))
                    || !is_uuid_claim(claims.get("sessionId"))
                {
                    return false;
                }
                if claimed_purpose == Some(JsonWebTokenPurpose::UserSession.as_str()) {
                    return true;
                }
                // Narrow rolling-upgrade legacy tolerance: no purpose claim and lifetime <= 15m.
                !has_purpose_claim
                    && lives_at_most(claims, EARLIER_RELEASE_ACCESS_TOKEN_LIFETIME_SECONDS)
            }
            JsonWebTokenPurpose::SsoSignIn => {
                if names_status_page || names_session {
                    return false;
                }
                if claimed_purpose == Some(JsonWebTokenPurpose::SsoSignIn.as_str()) {
                    return true;
                }
                !has_purpose_claim
                    && claims
                        .get("ssoProviderType")
                        .and_then(Value::as_str)
                        .is_some_and(|t| VALID_SSO_PROVIDER_TYPES.contains(&t))
            }
            JsonWebTokenPurpose::StatusPageSession => {
                if claimed_purpose == Some(JsonWebTokenPurpose::StatusPageSession.as_str()) {
                    return names_status_page;
                }
                !has_purpose_claim && names_status_page && names_session
            }
            JsonWebTokenPurpose::UserSessionSignOut => {
                claimed_purpose == Some(JsonWebTokenPurpose::UserSessionSignOut.as_str())
                    && !names_status_page
                    && !names_sso_provider
                    && is_uuid_claim(claims.get("userId"))
                    && is_uuid_claim(claims.get("sessionId"))
            }
            JsonWebTokenPurpose::StatusPageSessionSignOut => {
                claimed_purpose == Some(JsonWebTokenPurpose::StatusPageSessionSignOut.as_str())
                    && !names_sso_provider
                    && is_uuid_claim(claims.get("statusPageId"))
                    && is_uuid_claim(claims.get("userId"))
                    && is_uuid_claim(claims.get("sessionId"))
            }
            JsonWebTokenPurpose::DashboardPrivateUserSession
            | JsonWebTokenPurpose::DashboardPrivateUserSessionSignOut => {
                claimed_purpose == Some(purpose.as_str())
                    && !names_status_page
                    && !names_sso_provider
                    && is_uuid_claim(claims.get("dashboardId"))
                    && is_uuid_claim(claims.get("userId"))
                    && is_uuid_claim(claims.get("sessionId"))
            }
            JsonWebTokenPurpose::FormPrivateUserSession
            | JsonWebTokenPurpose::FormPrivateUserSessionSignOut => {
                claimed_purpose == Some(purpose.as_str())
                    && !names_status_page
                    && !names_sso_provider
                    && is_uuid_claim(claims.get("formId"))
                    && is_uuid_claim(claims.get("userId"))
                    && is_uuid_claim(claims.get("sessionId"))
            }
            JsonWebTokenPurpose::Reseller => {
                claimed_purpose == Some(JsonWebTokenPurpose::Reseller.as_str())
                    && !names_status_page
                    && !names_session
                    && !names_sso_provider
                    && is_truthy(claims.get("resellerId"))
            }
            JsonWebTokenPurpose::ProjectSsoConfirmation => {
                claimed_purpose == Some(JsonWebTokenPurpose::ProjectSsoConfirmation.as_str())
                    && !names_status_page
                    && !names_session
                    && is_truthy(claims.get("email"))
                    && is_uuid_claim(claims.get("projectId"))
                    && is_uuid_claim(claims.get("providerId"))
            }
        }
    }

    /// The token's times, as `jsonwebtoken`'s `verify` reads them: its `nbf`,
    /// and its `exp` unless an expired token is taken (`ignoreExpiration`),
    /// each when the token has one. A time that is not a number refuses the
    /// token ("invalid nbf value", "invalid exp value"); one that is, fraction
    /// and all, is compared with the whole seconds of now
    /// (`Math.floor(Date.now() / 1000)`): the token is refused before its
    /// `nbf`, and from its `exp` on.
    fn check_time_claims(
        claims: &Map<String, Value>,
        options: DecodeOptions,
    ) -> Result<(), AuthError> {
        let refused = || AuthError::BadData(INVALID_TOKEN_MESSAGE.to_string());
        let now = options.now.unwrap_or_else(Utc::now).timestamp() as f64;
        let time = |name: &str| match claims.get(name) {
            None => Ok(None),
            Some(value) => value.as_f64().map(Some).ok_or_else(refused),
        };
        let is_active = time("nbf")?.is_none_or(|nbf| nbf <= now);
        let is_expired = !options.accept_expired && time("exp")?.is_some_and(|exp| now >= exp);
        match is_active && !is_expired {
            true => Ok(()),
            false => Err(refused()),
        }
    }
}

/// The JSON object a claims (or state) struct serializes to.
pub(crate) fn to_claim_map<T: Serialize>(value: &T) -> Result<Map<String, Value>, AuthError> {
    claim_map_of(serde_json::to_value(value))
}

/// The claims of a serialized claims struct: always an object for the
/// structs signed here, refused otherwise.
fn claim_map_of(
    serialized: Result<Value, serde_json::Error>,
) -> Result<Map<String, Value>, AuthError> {
    match serialized {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(AuthError::Internal(
            "Failed to serialize JWT claims object.".to_string(),
        )),
    }
}

/// Whether a claim is truthy as JavaScript reads it (`Boolean(value)` in
/// `JSONWebToken.isFor`): any text but `""`, any number but `0`, `true`, and
/// every array and object.
fn is_truthy(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `JSONWebToken.isId`: text in the hyphenated UUID form, any case
/// (`ObjectID.isValidUUID`). `Uuid::parse_str` also takes the bare, braced
/// and `urn:uuid:` forms, which Node refuses.
fn is_uuid_claim(val: Option<&Value>) -> bool {
    val.and_then(Value::as_str).is_some_and(|s| {
        s.len() == 36
            && s.char_indices().all(|(i, c)| match i {
                8 | 13 | 18 | 23 => c == '-',
                _ => c.is_ascii_hexdigit(),
            })
    })
}

/// A time claim that is a number, as JavaScript reads one (`typeof ===
/// "number"`): any JSON number, fraction and all. Every number serde_json
/// reads is finite: a payload holding one too large for a double, such as
/// `1e400`, does not verify here, where Node would read it as `Infinity`,
/// and so as no time at all.
fn time_claim(claims: &Map<String, Value>, name: &str) -> Option<f64> {
    claims.get(name).and_then(Value::as_f64)
}

/// A time claim's seconds as whole ms: Node keeps `seconds * 1000` as it is,
/// fraction and all, and this rounds it up, so a whole ms compared with it
/// (`<=`, `>`) is answered as Node answers it. One past an i64's ms (some
/// 292 million years) is held to the last.
fn whole_ms(seconds: f64) -> i64 {
    (seconds * 1000.0).ceil() as i64
}

/// `JSONWebToken.livesAtMost`: whether a token was signed to last
/// `max_seconds` or less - its `exp` less its `iat`, both numbers.
fn lives_at_most(claims: &Map<String, Value>, max_seconds: i64) -> bool {
    match (time_claim(claims, "iat"), time_claim(claims, "exp")) {
        (Some(iat), Some(exp)) => exp - iat <= max_seconds as f64,
        _ => false,
    }
}

// ============================================================================
// 4. Exact OneUptime Cookie Definitions & Set-Cookie Builders
// ============================================================================

/// Exact cookie names matching `CookieName.ts` and `Cookie.ts`.
pub mod cookie_names {
    /// User access token JWT cookie (`HttpOnly`).
    pub const USER_TOKEN: &str = "user-token";
    /// User opaque refresh token cookie (`HttpOnly`).
    pub const USER_REFRESH_TOKEN: &str = "user-refresh-token";
    /// User sign-out cookie (`HttpOnly`, `SameSite=Strict`, `Path=/identity/logout`).
    pub const USER_SIGN_OUT: &str = "user-sign-out";
    /// Client-readable user ID cookie.
    pub const USER_ID: &str = "user-id";
    /// Client-readable user email cookie.
    pub const USER_EMAIL: &str = "user-email";
    /// Client-readable user display name cookie.
    pub const USER_NAME: &str = "user-name";
    /// Client-readable user timezone cookie.
    pub const USER_TIMEZONE: &str = "user-timezone";
    /// Client-readable master-admin indicator cookie.
    pub const USER_IS_MASTER_ADMIN: &str = "user-is-master-admin";
    /// Client-readable profile picture ID cookie.
    pub const USER_PROFILE_PIC_ID: &str = "user-profile-pic-id";
    /// Global SSO JWT cookie (`HttpOnly`).
    pub const GLOBAL_SSO_TOKEN: &str = "global-sso-token";
    /// Passkey anonymous login challenge cookie (`HttpOnly`, `SameSite=Strict`).
    pub const PASSKEY_LOGIN: &str = "oneuptime-passkey-login";

    /// Path for the user sign-out cookie (`POST /identity/logout`).
    pub const SESSION_SIGN_OUT_PATH: &str = "/identity/logout";
    /// Path prefix for status page sign-out cookies.
    pub const STATUS_PAGE_SIGN_OUT_PATH_PREFIX: &str = "/status-page-identity-api/logout";
    /// Path for public dashboard private user cookies.
    pub const PUBLIC_DASHBOARD_API_PATH: &str = "/public-dashboard-api";
    /// Path prefix for public dashboard private user sign-out cookies.
    pub const DASHBOARD_SIGN_OUT_PATH_PREFIX: &str = "/public-dashboard-api/private-user/logout";
    /// Path for form private user cookies.
    pub const FORM_API_PATH: &str = "/api/form";
    /// Path prefix for form private user sign-out cookies.
    pub const FORM_SIGN_OUT_PATH_PREFIX: &str = "/api/form/private-user/logout";

    /// Per-project SSO cookie name: `sso-<projectId>`.
    pub fn project_sso_cookie(project_id: &str) -> String {
        format!("sso-{project_id}")
    }

    /// Status page private user access token cookie: `user-token-<statusPageId>`.
    pub fn status_page_token_cookie(status_page_id: &str) -> String {
        format!("user-token-{status_page_id}")
    }

    /// Status page private user refresh token cookie: `user-refresh-token-<statusPageId>`.
    pub fn status_page_refresh_token_cookie(status_page_id: &str) -> String {
        format!("user-refresh-token-{status_page_id}")
    }

    /// Status page private user sign-out cookie: `user-sign-out-<statusPageId>`.
    pub fn status_page_sign_out_cookie(status_page_id: &str) -> String {
        format!("user-sign-out-{status_page_id}")
    }

    /// Status page master password cookie: `status-page-master-password-<statusPageId>`.
    pub fn status_page_master_password_cookie(status_page_id: &str) -> String {
        format!("status-page-master-password-{status_page_id}")
    }

    /// Status page sign-out cookie path: `/status-page-identity-api/logout/<statusPageId>`.
    pub fn status_page_sign_out_path(status_page_id: &str) -> String {
        format!("{STATUS_PAGE_SIGN_OUT_PATH_PREFIX}/{status_page_id}")
    }

    /// Dashboard private user access token cookie: `dashboard-private-user-token-<dashboardId>`.
    pub fn dashboard_private_user_token_cookie(dashboard_id: &str) -> String {
        format!("dashboard-private-user-token-{dashboard_id}")
    }

    /// Dashboard private user refresh token cookie: `dashboard-private-user-refresh-token-<dashboardId>`.
    pub fn dashboard_private_user_refresh_token_cookie(dashboard_id: &str) -> String {
        format!("dashboard-private-user-refresh-token-{dashboard_id}")
    }

    /// Dashboard private user sign-out cookie: `dashboard-private-user-sign-out-<dashboardId>`.
    pub fn dashboard_private_user_sign_out_cookie(dashboard_id: &str) -> String {
        format!("dashboard-private-user-sign-out-{dashboard_id}")
    }

    /// Dashboard master password cookie: `dashboard-master-password-<dashboardId>`.
    pub fn dashboard_master_password_cookie(dashboard_id: &str) -> String {
        format!("dashboard-master-password-{dashboard_id}")
    }

    /// Dashboard sign-out cookie path: `/public-dashboard-api/private-user/logout/<dashboardId>`.
    pub fn dashboard_sign_out_path(dashboard_id: &str) -> String {
        format!("{DASHBOARD_SIGN_OUT_PATH_PREFIX}/{dashboard_id}")
    }

    /// Form private user access token cookie: `form-private-user-token-<formId>`.
    pub fn form_private_user_token_cookie(form_id: &str) -> String {
        format!("form-private-user-token-{form_id}")
    }

    /// Form private user refresh token cookie: `form-private-user-refresh-token-<formId>`.
    pub fn form_private_user_refresh_token_cookie(form_id: &str) -> String {
        format!("form-private-user-refresh-token-{form_id}")
    }

    /// Form private user sign-out cookie: `form-private-user-sign-out-<formId>`.
    pub fn form_private_user_sign_out_cookie(form_id: &str) -> String {
        format!("form-private-user-sign-out-{form_id}")
    }

    /// Form sign-out cookie path: `/api/form/private-user/logout/<formId>`.
    pub fn form_sign_out_path(form_id: &str) -> String {
        format!("{FORM_SIGN_OUT_PATH_PREFIX}/{form_id}")
    }
}

/// Cookie `SameSite` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite {
    /// `SameSite=Lax` (default for most OneUptime cookies).
    Lax,
    /// `SameSite=Strict` (sign-out cookies, passkey challenge cookie).
    Strict,
    /// `SameSite=None` (requires `Secure`; used for HTTPS SAML mobile intent cookie).
    None,
}

impl SameSite {
    /// Wire header representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lax => "Lax",
            Self::Strict => "Strict",
            Self::None => "None",
        }
    }
}

/// Structured HTTP `Set-Cookie` builder matching OneUptime's `CookieUtil`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltCookie {
    /// Cookie name.
    pub name: String,
    /// Raw cookie value.
    pub value: String,
    /// Path attribute (default `"/"`).
    pub path: String,
    /// Optional `Max-Age` in seconds.
    pub max_age: Option<i64>,
    /// `HttpOnly` flag.
    pub http_only: bool,
    /// `SameSite` attribute.
    pub same_site: SameSite,
    /// `Secure` flag (automatically enabled on HTTPS or when `SameSite=None`).
    pub secure: bool,
}

impl BuiltCookie {
    /// Starts a new cookie with `Path=/`, `SameSite=Lax`, and `Secure` derived from `protocol`.
    pub fn new(name: impl Into<String>, value: impl Into<String>, protocol: HttpProtocol) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            path: "/".to_string(),
            max_age: None,
            http_only: false,
            same_site: SameSite::Lax,
            secure: protocol.is_https(),
        }
    }

    /// Builds a cookie that takes `name` away at `path`: no value, expiring at
    /// the epoch, as express's `res.clearCookie` writes it.
    pub fn removal(
        name: impl Into<String>,
        path: impl Into<String>,
        protocol: HttpProtocol,
        http_only: bool,
    ) -> Self {
        Self {
            name: name.into(),
            value: String::new(),
            path: path.into(),
            max_age: None,
            http_only,
            same_site: SameSite::Lax,
            secure: protocol.is_https(),
        }
    }

    /// Sets `HttpOnly`.
    pub fn http_only(mut self, enabled: bool) -> Self {
        self.http_only = enabled;
        self
    }

    /// Sets `SameSite` (automatically sets `Secure` when `SameSite::None`).
    pub fn same_site(mut self, same_site: SameSite) -> Self {
        self.same_site = same_site;
        if same_site == SameSite::None {
            self.secure = true;
        }
        self
    }

    /// Sets `Path`.
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = path.into();
        self
    }

    /// Sets `Max-Age` in seconds.
    pub fn max_age(mut self, seconds: i64) -> Self {
        self.max_age = Some(seconds.max(0));
        self
    }

    /// Formats the complete `Set-Cookie` header value.
    pub fn to_header_value(&self) -> String {
        self.to_header_value_at(Utc::now())
    }

    /// The `Set-Cookie` value as express's `res.cookie` writes it at `now`
    /// (cookie 0.7's `serialize`): the value URI-component encoded, then
    /// `Max-Age`, `Path`, `Expires` (`now` plus `Max-Age`; the epoch for a
    /// cookie taken away, as `res.clearCookie` writes it), `HttpOnly`,
    /// `Secure` and `SameSite`.
    pub fn to_header_value_at(&self, now: DateTime<Utc>) -> String {
        let mut out = format!(
            "{}={}",
            self.name,
            crate::saml::encode_uri_component(&self.value)
        );
        let expires = match self.max_age {
            Some(max_age) => {
                out.push_str(&format!("; Max-Age={max_age}"));
                now + chrono::Duration::seconds(max_age)
            }
            None => DateTime::<Utc>::UNIX_EPOCH,
        };
        out.push_str(&format!("; Path={}", self.path));
        if self.max_age.is_some() || self.value.is_empty() {
            out.push_str(&format!(
                "; Expires={}",
                expires.format("%a, %d %b %Y %H:%M:%S GMT")
            ));
        }
        if self.http_only {
            out.push_str("; HttpOnly");
        }
        if self.secure {
            out.push_str("; Secure");
        }
        out.push_str(&format!("; SameSite={}", self.same_site.as_str()));
        out
    }
}

/// Parameters for building the full user session cookie bundle (`CookieUtil.setUserCookie`).
#[derive(Clone)]
pub struct UserSessionCookieInput<'a> {
    /// User UUID.
    pub user_id: &'a str,
    /// User email.
    pub email: &'a str,
    /// User display name.
    pub name: &'a str,
    /// Optional timezone.
    pub timezone: Option<&'a str>,
    /// Whether master admin.
    pub is_master_admin: bool,
    /// Optional profile picture UUID.
    pub profile_pic_id: Option<&'a str>,
    /// Signed access token JWT (`user-session`).
    pub access_token: &'a str,
    /// Access token TTL in seconds.
    pub access_token_ttl_seconds: i64,
    /// Opaque refresh token.
    pub refresh_token: &'a str,
    /// Refresh token TTL in seconds.
    pub refresh_token_ttl_seconds: i64,
    /// Signed sign-out cookie JWT (`user-session-sign-out`).
    pub sign_out_token: &'a str,
    /// Protocol for `Secure` flag.
    pub protocol: HttpProtocol,
}

/// The access, refresh and sign-out tokens are credentials: none is printed.
impl std::fmt::Debug for UserSessionCookieInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserSessionCookieInput")
            .field("user_id", &self.user_id)
            .field("email", &self.email)
            .field("is_master_admin", &self.is_master_admin)
            .field("access_token_ttl_seconds", &self.access_token_ttl_seconds)
            .field("refresh_token_ttl_seconds", &self.refresh_token_ttl_seconds)
            .finish_non_exhaustive()
    }
}

/// Builds the full user session `Set-Cookie` bundle matching `CookieUtil.setUserCookie`.
pub fn build_user_session_cookies(input: &UserSessionCookieInput<'_>) -> Vec<BuiltCookie> {
    let p = input.protocol;
    let refresh_ttl = input.refresh_token_ttl_seconds.max(0);
    // What the pages show of the account, kept thirty days whatever the
    // session's own length; a value the account has not set is not sent.
    let shown = |name: &str, value: &str| {
        BuiltCookie::new(name, value, p).max_age(USER_DETAIL_COOKIE_TTL_SECONDS)
    };
    let mut cookies = vec![
        BuiltCookie::new(cookie_names::USER_TOKEN, input.access_token, p)
            .http_only(true)
            .max_age(input.access_token_ttl_seconds),
        BuiltCookie::new(cookie_names::USER_REFRESH_TOKEN, input.refresh_token, p)
            .http_only(true)
            .max_age(refresh_ttl),
        BuiltCookie::new(cookie_names::USER_SIGN_OUT, input.sign_out_token, p)
            .http_only(true)
            .same_site(SameSite::Strict)
            .path(cookie_names::SESSION_SIGN_OUT_PATH)
            .max_age(refresh_ttl),
        shown(cookie_names::USER_ID, input.user_id),
        shown(cookie_names::USER_EMAIL, input.email),
    ];
    let details = [
        (cookie_names::USER_NAME, Some(input.name)),
        (cookie_names::USER_TIMEZONE, input.timezone),
    ];
    for (name, value) in details {
        cookies.extend(value.filter(|v| !v.is_empty()).map(|v| shown(name, v)));
    }
    // Taken away from anyone who is not a master admin (any more).
    cookies.push(if input.is_master_admin {
        shown(cookie_names::USER_IS_MASTER_ADMIN, "true")
    } else {
        BuiltCookie::removal(cookie_names::USER_IS_MASTER_ADMIN, "/", p, false)
    });
    let picture = input.profile_pic_id.filter(|v| !v.is_empty());
    cookies.extend(picture.map(|pic| shown(cookie_names::USER_PROFILE_PIC_ID, pic)));
    cookies
}

/// How long the cookies the pages read the account's details from last:
/// thirty days (`CookieUtil.setUserCookie`).
pub const USER_DETAIL_COOKIE_TTL_SECONDS: i64 = 30 * 24 * 60 * 60;

/// Builds a per-project SSO cookie (`sso-<projectId>`).
pub fn build_project_sso_cookie(
    project_id: &str,
    sso_token: &str,
    ttl_seconds: i64,
    protocol: HttpProtocol,
) -> BuiltCookie {
    BuiltCookie::new(
        cookie_names::project_sso_cookie(project_id),
        sso_token,
        protocol,
    )
    .http_only(true)
    .max_age(ttl_seconds)
}

/// Builds the global SSO cookie (`global-sso-token`).
pub fn build_global_sso_cookie(
    global_sso_token: &str,
    ttl_seconds: i64,
    protocol: HttpProtocol,
) -> BuiltCookie {
    BuiltCookie::new(cookie_names::GLOBAL_SSO_TOKEN, global_sso_token, protocol)
        .http_only(true)
        .max_age(ttl_seconds)
}

/// Builds status page private user session cookies.
pub fn build_status_page_session_cookies(
    status_page_id: &str,
    access_token: &str,
    refresh_token: &str,
    sign_out_token: &str,
    access_ttl_seconds: i64,
    refresh_ttl_seconds: i64,
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    vec![
        BuiltCookie::new(
            cookie_names::status_page_token_cookie(status_page_id),
            access_token,
            protocol,
        )
        .http_only(true)
        .max_age(access_ttl_seconds),
        BuiltCookie::new(
            cookie_names::status_page_refresh_token_cookie(status_page_id),
            refresh_token,
            protocol,
        )
        .http_only(true)
        .max_age(refresh_ttl_seconds),
        BuiltCookie::new(
            cookie_names::status_page_sign_out_cookie(status_page_id),
            sign_out_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::status_page_sign_out_path(status_page_id))
        .max_age(refresh_ttl_seconds),
    ]
}

/// Builds dashboard private user session cookies scoped to `/public-dashboard-api`.
pub fn build_dashboard_private_user_cookies(
    dashboard_id: &str,
    access_token: &str,
    refresh_token: &str,
    sign_out_token: &str,
    access_ttl_seconds: i64,
    refresh_ttl_seconds: i64,
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    vec![
        BuiltCookie::new(
            cookie_names::dashboard_private_user_token_cookie(dashboard_id),
            access_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::PUBLIC_DASHBOARD_API_PATH)
        .max_age(access_ttl_seconds),
        BuiltCookie::new(
            cookie_names::dashboard_private_user_refresh_token_cookie(dashboard_id),
            refresh_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::PUBLIC_DASHBOARD_API_PATH)
        .max_age(refresh_ttl_seconds),
        BuiltCookie::new(
            cookie_names::dashboard_private_user_sign_out_cookie(dashboard_id),
            sign_out_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::dashboard_sign_out_path(dashboard_id))
        .max_age(refresh_ttl_seconds),
    ]
}

/// Builds form private user session cookies scoped to `/api/form`.
pub fn build_form_private_user_cookies(
    form_id: &str,
    access_token: &str,
    refresh_token: &str,
    sign_out_token: &str,
    access_ttl_seconds: i64,
    refresh_ttl_seconds: i64,
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    vec![
        BuiltCookie::new(
            cookie_names::form_private_user_token_cookie(form_id),
            access_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::FORM_API_PATH)
        .max_age(access_ttl_seconds),
        BuiltCookie::new(
            cookie_names::form_private_user_refresh_token_cookie(form_id),
            refresh_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::FORM_API_PATH)
        .max_age(refresh_ttl_seconds),
        BuiltCookie::new(
            cookie_names::form_private_user_sign_out_cookie(form_id),
            sign_out_token,
            protocol,
        )
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::form_sign_out_path(form_id))
        .max_age(refresh_ttl_seconds),
    ]
}

/// Parses a `Cookie` header as Node's `cookie-parser` does (cookie 0.7's
/// `parse`): the first value of a name wins, surrounding double quotes are
/// dropped, and a value is URI-component decoded, or kept as sent when it is
/// not valid percent-encoding.
pub fn parse_cookie_header(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for (key, value) in cookie_pairs(raw) {
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        map.entry(key.to_string()).or_insert_with(|| {
            percent_decode_str(value)
                .decode_utf8()
                .map_or_else(|_| value.to_string(), |decoded| decoded.into_owned())
        });
    }
    map
}

/// A `Cookie` header's name and value pairs as sent, each trimmed; a pair
/// without a name, or without `=`, is passed over.
fn cookie_pairs(raw: &str) -> impl Iterator<Item = (&str, &str)> {
    raw.split(';')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()))
        .filter(|(key, _)| !key.is_empty())
}

/// The names of the cookies a `Cookie` header sends, each once, in the
/// order Node goes through `req.cookies` (`for ... in` over what cookie
/// 0.7's `parse` made): names that are array indexes first, from the
/// smallest, then the others in the order they first came.
pub fn cookie_names_in_order(raw: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut names: Vec<&str> = cookie_pairs(raw)
        .map(|(name, _)| name)
        .filter(|name| seen.insert(*name))
        .collect();
    names.sort_by_key(|name| array_index(name).map_or((1, 0), |index| (0, index)));
    names.into_iter().map(ToString::to_string).collect()
}

/// `name` as a JavaScript array index: digits without a leading zero, for
/// a number below 2^32 - 1.
fn array_index(name: &str) -> Option<u32> {
    let is_canonical = name == "0" || !name.starts_with('0');
    let is_digits = name.bytes().all(|b| b.is_ascii_digit());
    let index = name.parse::<u32>().ok()?;
    (is_canonical && is_digits && index < u32::MAX).then_some(index)
}

/// Whether express can write a cookie named `name`: cookie 0.7's
/// `serialize` takes RFC 7230 tokens only.
fn is_cookie_name(name: &str) -> bool {
    let is_token_char = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    !name.is_empty() && name.bytes().all(is_token_char)
}

/// What Node's `CookieUtil.removeAllCookies` sets: every cookie the
/// `Cookie` header sends taken away at `/`, the session's sign-out cookie
/// at its own path (`removeSessionSignOutCookie`), and the refresh token's
/// always, sent or not. A name express cannot write is passed over: Node's
/// throws on it, failing the answer with a 500.
pub fn build_all_cookies_removal(
    cookie_header: Option<&str>,
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    let names = cookie_header.map(cookie_names_in_order).unwrap_or_default();
    let mut removed: Vec<BuiltCookie> = names
        .iter()
        .filter(|name| is_cookie_name(name))
        .map(|name| {
            if name == cookie_names::USER_SIGN_OUT {
                BuiltCookie::removal(name, cookie_names::SESSION_SIGN_OUT_PATH, protocol, true)
                    .same_site(SameSite::Strict)
            } else {
                BuiltCookie::removal(name, "/", protocol, false)
            }
        })
        .collect();
    let refresh_token = cookie_names::USER_REFRESH_TOKEN;
    removed.push(BuiltCookie::removal(refresh_token, "/", protocol, false));
    removed
}

/// What a status page's refused refresh sets (`endRefresh`): its access
/// and refresh token cookies taken away at `/`.
pub fn build_status_page_session_removal(
    status_page_id: &str,
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    let names = [
        cookie_names::status_page_token_cookie(status_page_id),
        cookie_names::status_page_refresh_token_cookie(status_page_id),
    ];
    let removal = |name| BuiltCookie::removal(name, "/", protocol, false);
    names.into_iter().map(removal).collect()
}

/// What else a status page's sign-out takes away
/// (`removeStatusPageSessionCookies`): its sign-out cookie at its own path,
/// and the master password the browser was let in with.
pub fn build_status_page_sign_out_removal(
    status_page_id: &str,
    protocol: HttpProtocol,
) -> [BuiltCookie; 2] {
    let sign_out = cookie_names::status_page_sign_out_cookie(status_page_id);
    let sign_out_path = cookie_names::status_page_sign_out_path(status_page_id);
    let master_password = cookie_names::status_page_master_password_cookie(status_page_id);
    [
        BuiltCookie::removal(sign_out, &sign_out_path, protocol, true).same_site(SameSite::Strict),
        BuiltCookie::removal(master_password, "/", protocol, true),
    ]
}

/// What `CookieUtil.removeDashboardPrivateUserCookies` sets: a dashboard's
/// three session cookies taken away where they were set.
pub fn build_dashboard_private_user_removal(
    dashboard_id: &str,
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    private_user_removal(
        [
            cookie_names::dashboard_private_user_token_cookie(dashboard_id),
            cookie_names::dashboard_private_user_refresh_token_cookie(dashboard_id),
        ],
        cookie_names::PUBLIC_DASHBOARD_API_PATH,
        (
            cookie_names::dashboard_private_user_sign_out_cookie(dashboard_id),
            cookie_names::dashboard_sign_out_path(dashboard_id),
        ),
        protocol,
    )
}

/// What `CookieUtil.removeFormPrivateUserCookies` sets: a form's three
/// session cookies taken away where they were set.
pub fn build_form_private_user_removal(form_id: &str, protocol: HttpProtocol) -> Vec<BuiltCookie> {
    private_user_removal(
        [
            cookie_names::form_private_user_token_cookie(form_id),
            cookie_names::form_private_user_refresh_token_cookie(form_id),
        ],
        cookie_names::FORM_API_PATH,
        (
            cookie_names::form_private_user_sign_out_cookie(form_id),
            cookie_names::form_sign_out_path(form_id),
        ),
        protocol,
    )
}

/// A dashboard's or form's session cookies taken away: its tokens at
/// `api_path`, its sign-out cookie at its own path, each `HttpOnly` and
/// `SameSite=Strict`.
fn private_user_removal(
    tokens: [String; 2],
    api_path: &str,
    (sign_out, sign_out_path): (String, String),
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    let removal = |name: String, path: &str| {
        BuiltCookie::removal(name, path, protocol, true).same_site(SameSite::Strict)
    };
    let mut removed: Vec<BuiltCookie> = tokens
        .into_iter()
        .map(|name| removal(name, api_path))
        .collect();
    removed.push(removal(sign_out, &sign_out_path));
    removed
}

// ============================================================================
// 5. CredentialGuard
// ============================================================================

/// Guards unauthenticated identity lookups against null, empty, or whitespace-only identifiers.
#[derive(Debug, Clone, Copy)]
pub struct CredentialGuard;

impl CredentialGuard {
    /// Returns `true` if `value` is a non-empty, non-whitespace string with no NUL bytes.
    pub fn is_present_str(value: Option<&str>) -> bool {
        match value {
            Some(s) => !s.trim().is_empty() && !s.contains('\0'),
            None => false,
        }
    }

    /// Returns `true` if a JSON value is safe to use as an authentication predicate.
    pub fn is_present_value(value: Option<&Value>) -> bool {
        match value {
            None | Some(Value::Null) => false,
            Some(Value::String(s)) => Self::is_present_str(Some(s)),
            Some(Value::Array(arr)) => !arr.is_empty(),
            Some(Value::Object(obj)) => !obj.is_empty(),
            Some(Value::Bool(_) | Value::Number(_)) => true,
        }
    }

    /// Returns the trimmed string if present, or `AuthError::BadData` (`"<field_label> is required."`
    /// or `custom_message`).
    pub fn assert_present<'a>(
        value: Option<&'a str>,
        field_label: &str,
        custom_message: Option<&str>,
    ) -> Result<&'a str, AuthError> {
        match value {
            Some(s) if Self::is_present_str(Some(s)) => Ok(s.trim()),
            _ => Err(AuthError::BadData(
                custom_message
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("{field_label} is required.")),
            )),
        }
    }

    /// Asserts every `(value, field_label, custom_message)` entry is present, reporting the first failure.
    pub fn assert_all_present<'a>(
        fields: &[(&'a Option<String>, &'a str, Option<&'a str>)],
    ) -> Result<(), AuthError> {
        for (value, label, msg) in fields {
            let _ = Self::assert_present(value.as_deref(), label, *msg)?;
        }
        Ok(())
    }
}

// ============================================================================
// 6. MasterAdminTwoFactorRequirement (Fail-Closed)
// ============================================================================

/// Minimal account projection evaluated by `MasterAdminTwoFactorRequirement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TwoFactorRequirementAccount {
    /// Whether the account has master admin privileges.
    pub is_master_admin: bool,
    /// Whether the account has its own 2FA switch turned on.
    pub enable_two_factor_auth: bool,
    /// Whether the account's password was auto-generated (SSO-only account, not password-authenticated).
    pub is_password_generated: bool,
}

/// Server-wide master admin 2FA requirement policy (`MasterAdminTwoFactorRequirement.ts`).
#[derive(Debug, Clone, Copy)]
pub struct MasterAdminTwoFactorRequirement;

impl MasterAdminTwoFactorRequirement {
    /// Whether the server's master-admin 2FA requirement covers `account`:
    /// master admins whose password is NOT auto-generated.
    pub const fn is_covered(account: TwoFactorRequirementAccount) -> bool {
        account.is_master_admin && !account.is_password_generated
    }

    /// Evaluates whether a sign-in for `account` requires a second factor.
    ///
    /// - If `account.enable_two_factor_auth` is `true`, returns `Ok(true)` immediately.
    /// - If `!is_covered(account)`, returns `Ok(false)` without querying config.
    /// - Otherwise evaluates `read_server_switch()`: **fails closed** (`Err`) if the config
    ///   cannot be read!
    pub fn is_required_of<F>(
        account: TwoFactorRequirementAccount,
        read_server_switch: F,
    ) -> Result<bool, AuthError>
    where
        F: FnOnce() -> Result<bool, AuthError>,
    {
        if account.enable_two_factor_auth {
            return Ok(true);
        }
        if !Self::is_covered(account) {
            return Ok(false);
        }
        read_server_switch()
    }
}

// ============================================================================
// 7. RFC 6238 TOTP & Two-Factor Backup Codes
// ============================================================================

type HmacSha1 = Hmac<Sha1>;

/// Generates a random 20-byte base32-encoded TOTP secret.
pub fn generate_totp_secret() -> String {
    let mut bytes = [0u8; 20];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    BASE32_NOPAD.encode(&bytes)
}

/// The name an authenticator app enrolled at sign-in is given
/// (`SIGN_IN_AUTHENTICATOR_APP_NAME`).
pub const SIGN_IN_AUTHENTICATOR_APP_NAME: &str = "Authenticator App";

/// The `otpauth://` address an authenticator app scans for `secret`
/// (`TotpAuth.generateUri`: OTPAuth's `TOTP.toString()` with issuer
/// `OneUptime`, the account's email as label, SHA1, 6 digits, 30 seconds).
pub fn totp_otp_url(secret: &str, email: &str) -> String {
    let issuer = crate::saml::encode_uri_component("OneUptime");
    format!(
        "otpauth://totp/{issuer}:{}?issuer={issuer}&secret={secret}&algorithm=SHA1&digits=6&period=30",
        crate::saml::encode_uri_component(email)
    )
}

/// Steps either side of now whose code is taken (`TotpAuth.ts`
/// `TotpValidationWindow`): three steps of 30 seconds.
pub const TOTP_VALIDATION_WINDOW: i64 = 3;

/// The HMAC an authenticator code is computed with (`SupportedTotpAlgorithms`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TotpAlgorithm {
    /// HMAC-SHA-1, which the URIs OneUptime shows ask for (`DefaultTotpAlgorithm`).
    Sha1,
    /// HMAC-SHA-256.
    Sha256,
}

/// The algorithms a code is tried with, in Node's order.
const TOTP_ALGORITHMS: [TotpAlgorithm; 2] = [TotpAlgorithm::Sha1, TotpAlgorithm::Sha256];

/// The key a base 32 secret holds, read as otpauth reads it: spaces and
/// trailing `=` dropped, any case.
fn decode_totp_secret(secret_base32: &str) -> Option<Vec<u8>> {
    let normalized = secret_base32
        .trim()
        .trim_end_matches('=')
        .replace(' ', "")
        .to_ascii_uppercase();
    BASE32_NOPAD.decode(normalized.as_bytes()).ok()
}

/// `HMAC(key, counter)` with `M`, which takes keys of any length.
fn totp_digest<M: Mac + hmac::digest::KeyInit>(key: &[u8], counter: u64) -> Option<Vec<u8>> {
    let mut mac = <M as hmac::digest::KeyInit>::new_from_slice(key).ok()?;
    mac.update(&counter.to_be_bytes());
    Some(mac.finalize().into_bytes().to_vec())
}

/// The six-digit code of `counter` (RFC 4226 dynamic truncation).
fn totp_code_at(key: &[u8], counter: u64, algorithm: TotpAlgorithm) -> Option<String> {
    let digest = match algorithm {
        TotpAlgorithm::Sha1 => totp_digest::<HmacSha1>(key, counter)?,
        TotpAlgorithm::Sha256 => totp_digest::<Hmac<Sha256>>(key, counter)?,
    };
    let offset = usize::from(digest[digest.len() - 1] & 0x0f);
    let binary = u32::from_be_bytes([
        digest[offset] & 0x7f,
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]);
    Some(format!("{:06}", binary % 1_000_000))
}

/// Computes the 6-digit RFC 6238 code (SHA-1, 30-second steps) for
/// `secret_base32` at Unix time `unix_seconds`.
pub fn generate_totp_code(secret_base32: &str, unix_seconds: u64) -> Result<String, AuthError> {
    generate_totp_code_with(secret_base32, unix_seconds, TotpAlgorithm::Sha1)
}

/// Computes the 6-digit RFC 6238 code with `algorithm`.
pub fn generate_totp_code_with(
    secret_base32: &str,
    unix_seconds: u64,
    algorithm: TotpAlgorithm,
) -> Result<String, AuthError> {
    decode_totp_secret(secret_base32)
        .and_then(|key| totp_code_at(&key, unix_seconds / 30, algorithm))
        .ok_or_else(|| AuthError::BadData("Invalid TOTP secret.".to_string()))
}

/// Whether `code` is the authenticator code of `secret_base32`, as Node's
/// `TotpAuth.verifyToken` decides: only its digits are read ("123 456" is
/// "123456"), it must have six, and it may be the code of any step within
/// `TOTP_VALIDATION_WINDOW` of now, computed with SHA-1 or SHA-256 (an app
/// given a SHA-256 URI). An empty or unreadable secret verifies nothing.
/// Each comparison is in constant time.
pub fn verify_totp_code(secret_base32: &str, code: &str, now_unix_seconds: u64) -> bool {
    let digits: String = code.chars().filter(char::is_ascii_digit).collect();
    if secret_base32.is_empty() || digits.len() != 6 {
        return false;
    }
    let Some(key) = decode_totp_secret(secret_base32) else {
        return false;
    };
    let now_counter = now_unix_seconds / 30;
    TOTP_ALGORITHMS.iter().any(|&algorithm| {
        (-TOTP_VALIDATION_WINDOW..=TOTP_VALIDATION_WINDOW).any(|delta| {
            now_counter
                .checked_add_signed(delta)
                .and_then(|counter| totp_code_at(&key, counter, algorithm))
                .is_some_and(|expected| bool::from(expected.as_bytes().ct_eq(digits.as_bytes())))
        })
    })
}

/// The characters of a backup code (`TwoFactorBackupCode.ts`
/// `BackupCodeAlphabet`): Crockford's base 32, with no `I`, `L`, `O` or `U`.
pub const BACKUP_CODE_ALPHABET: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Characters in a backup code (`BackupCodeLength`): 50 bits.
pub const BACKUP_CODE_LENGTH: usize = 10;

/// Backup codes in a set (`BackupCodeSetSize`).
pub const BACKUP_CODE_SET_SIZE: usize = 10;

/// Characters between the dashes of a code as it is shown.
const BACKUP_CODE_DISPLAY_GROUP_LENGTH: usize = 5;

/// Generates a set of `BACKUP_CODE_SET_SIZE` distinct codes for `user_id`, as
/// `(shown, hash)`: the code in groups of five (`ABCDE-FGHJK`), and its
/// `hash_backup_code` under `encryption_secret` (`generateCodeSet`).
pub fn generate_backup_codes(user_id: &str, encryption_secret: &str) -> Vec<(String, String)> {
    let alphabet = BACKUP_CODE_ALPHABET.as_bytes();
    let mut codes: Vec<String> = Vec::with_capacity(BACKUP_CODE_SET_SIZE);
    while codes.len() < BACKUP_CODE_SET_SIZE {
        let mut raw = [0u8; BACKUP_CODE_LENGTH];
        rand::rngs::OsRng.fill_bytes(&mut raw);
        // 256 is a multiple of the alphabet's 32 characters: no bias.
        let code: String = raw
            .iter()
            .map(|b| char::from(alphabet[usize::from(*b) % alphabet.len()]))
            .collect();
        // A set, as Node's: a code drawn twice is kept once.
        let is_new = !codes.contains(&code);
        codes.extend(is_new.then_some(code));
    }
    codes
        .into_iter()
        .map(|code| {
            let hash = hash_backup_code(&code, user_id, encryption_secret);
            let shown = code
                .as_bytes()
                .chunks(BACKUP_CODE_DISPLAY_GROUP_LENGTH)
                .map(String::from_utf8_lossy)
                .collect::<Vec<_>>()
                .join("-");
            (shown, hash)
        })
        .collect()
}

/// A typed backup code as it is hashed (`normalizeCode`): upper case, `I`
/// and `L` read as `1` and `O` as `0`, and every character outside the
/// alphabet (dashes, spaces) dropped.
pub fn normalize_backup_code(raw: &str) -> String {
    raw.to_uppercase()
        .chars()
        .map(|c| match c {
            'I' | 'L' => '1',
            'O' => '0',
            other => other,
        })
        .filter(|c| BACKUP_CODE_ALPHABET.contains(*c))
        .collect()
}

/// A backup code's stored hash, as Node's `TwoFactorBackupCode.hashCode`
/// writes it: HMAC-SHA256 keyed by `ENCRYPTION_SECRET` over the scheme, the
/// account and the normalized code, each as `<length>:<text>`. Keyed, so a
/// copy of the table does not give the codes away to a 2^50 search; bound to
/// the account, so one user's code is no other's.
pub fn hash_backup_code(code: &str, user_id: &str, encryption_secret: &str) -> String {
    let message: String = ["v1", user_id, &normalize_backup_code(code)]
        .iter()
        .map(|part| format!("{}:{part}", part.len()))
        .collect();
    hex::encode(ou_crypto::derive_purpose_key(encryption_secret, &message))
}

/// Generates a CSPRNG opaque token encoded as 64 lowercase hex chars.
pub fn generate_opaque_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use uuid::Uuid;

    /// The address Node's `TotpAuth.generateUri` gave for this secret and
    /// email (OTPAuth's `TOTP.toString()`, run with ts-jest).
    #[test]
    fn otp_urls_are_the_ones_node_writes() {
        assert_eq!(
            totp_otp_url("JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP", "ada+test@example.com"),
            "otpauth://totp/OneUptime:ada%2Btest%40example.com?issuer=OneUptime&secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&algorithm=SHA1&digits=6&period=30"
        );
        // `TotpAuth.generateSecret()`: twenty bytes, in base32.
        assert_eq!(generate_totp_secret().len(), 32);
    }

    #[test]
    fn token_signing_key_uses_operator_secret_or_bootstraps_installation_key(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let op = TokenSigningKey::from_encryption_secret(Some("my-strong-operator-secret-xyz"));
        assert!(op.is_encryption_secret_used());
        assert!(!op.is_installation_key_loaded());
        assert_eq!(op.active_key(), "my-strong-operator-secret-xyz");
        let _ = format!("{op:?}");

        // Placeholders & unset never sign with the placeholder string.
        for placeholder in [
            None,
            Some(""),
            Some("   "),
            Some("secret"),
            Some("please-change-this-to-random-value"),
        ] {
            let mut key = TokenSigningKey::from_encryption_secret(placeholder);
            assert!(!key.is_encryption_secret_used());
            assert!(TokenSigningKey::is_well_formed_installation_key(
                key.active_key()
            ));
            assert_ne!(key.active_key(), "secret");
            assert_ne!(key.active_key(), "please-change-this-to-random-value");

            let inst = TokenSigningKey::generate_installation_key();
            assert!(TokenSigningKey::is_well_formed_installation_key(&inst));
            key.use_installation_key(&inst)?;
            assert!(key.is_installation_key_loaded());
            assert_eq!(key.active_key(), inst);

            // Reject malformed installation keys
            assert!(key.use_installation_key("too-short").is_err());
            assert!(key.use_installation_key("Z".repeat(64)).is_err());
        }

        // derive_key matches ou_crypto::derive_purpose_key
        let derived = op.derive_key("project-sso-confirmation");
        assert_eq!(
            derived,
            ou_crypto::derive_purpose_key(
                "my-strong-operator-secret-xyz",
                "project-sso-confirmation"
            )
        );
        Ok(())
    }

    #[test]
    fn password_hash_scrypt_legacy_rotation_and_anti_enumeration(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let salt = PasswordHash::generate_salt();
        assert_eq!(salt.len(), 64);

        let cur = "current-encryption-secret-123";
        let prev = "previous-encryption-secret-456";

        let hashed = PasswordHash::hash("CorrectHorseBatteryStaple!", &salt, cur)?;
        assert!(hashed.starts_with(PASSWORD_HASH_CURRENT_PREFIX));
        assert!(!PasswordHash::needs_upgrade(&hashed));
        assert!(!PasswordHash::needs_upgrade(""));

        let parsed = PasswordHash::parse(&hashed).ok_or("parse scrypt")?;
        assert_eq!((parsed.n, parsed.r, parsed.p), (16_384, 8, 1));
        assert!(PasswordHash::parse("scrypt$N=2097152,r=8,p=1$dead").is_none()); // > 2^20
        assert!(PasswordHash::parse("scrypt$N=16384,r=33,p=1$dead").is_none()); // r > 32
        assert!(PasswordHash::parse("scrypt$N=16384,r=8,p=17$dead").is_none()); // p > 16

        // Direct verify & wrong password
        assert!(PasswordHash::verify(
            "CorrectHorseBatteryStaple!",
            &hashed,
            Some(&salt),
            cur
        )?);
        assert!(!PasswordHash::verify("wrong", &hashed, Some(&salt), cur)?);
        assert!(!PasswordHash::verify("", &hashed, Some(&salt), cur)?);
        assert!(!PasswordHash::verify("pw", "", Some(&salt), cur)?);

        // Rotation fallback from ENCRYPTION_SECRET_PREVIOUS
        let old_hashed = PasswordHash::hash("CorrectHorseBatteryStaple!", &salt, prev)?;
        let out = PasswordHash::verify_with_rotation(
            "CorrectHorseBatteryStaple!",
            &old_hashed,
            Some(&salt),
            cur,
            Some(prev),
        )?;
        assert!(out.matched);
        assert!(out.matched_previous_secret);
        assert!(out.needs_upgrade);

        let cur_out = PasswordHash::verify_with_rotation(
            "CorrectHorseBatteryStaple!",
            &hashed,
            Some(&salt),
            cur,
            Some(prev),
        )?;
        assert!(cur_out.matched);
        assert!(!cur_out.matched_previous_secret);
        assert!(!cur_out.needs_upgrade);

        let miss =
            PasswordHash::verify_with_rotation("wrong", &hashed, Some(&salt), cur, Some(prev))?;
        assert!(!miss.matched);

        // Legacy salted SHA-256 and bare SHA-256
        let v2 = PasswordHash::legacy_hash_v2("legacy-pass", cur, &salt);
        assert!(PasswordHash::needs_upgrade(&v2));
        assert!(PasswordHash::verify("legacy-pass", &v2, Some(&salt), cur)?);

        let bare = PasswordHash::legacy_hash_bare("legacy-pass", cur);
        assert!(PasswordHash::verify(
            "legacy-pass",
            &bare,
            Some(&salt),
            cur
        )?);
        assert!(PasswordHash::verify("legacy-pass", &bare, None, cur)?);

        // Constant-time equal & spend_verification_time
        assert!(PasswordHash::timing_safe_equal("abc", "abc"));
        assert!(!PasswordHash::timing_safe_equal("abc", "abd"));
        PasswordHash::spend_verification_time("", cur, Some(prev))?;
        PasswordHash::spend_verification_time("nonexistent-user-pw", cur, Some(prev))?;
        Ok(())
    }

    #[test]
    fn jwt_purpose_enforcement_and_rolling_upgrade_tolerance(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let key = TokenSigningKey::from_encryption_secret(Some("jwt-test-secret-01"));
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("now")?;
        let user_id = Uuid::new_v4().to_string();
        let session_id = Uuid::new_v4().to_string();
        let project_id = Uuid::new_v4().to_string();
        let status_page_id = Uuid::new_v4().to_string();
        let dashboard_id = Uuid::new_v4().to_string();
        let form_id = Uuid::new_v4().to_string();
        let provider_id = Uuid::new_v4().to_string();

        // 1. UserSession token cannot be used as SsoSignIn, StatusPageSession, SignOut, etc.
        let user_tok = JsonWebToken::sign_user_login_token(
            &key,
            &UserSessionClaims {
                user_id: user_id.clone(),
                email: "alice@example.com".to_string(),
                name: "Alice".to_string(),
                timezone: Some("UTC".to_string()),
                is_master_admin: false,
                is_global_login: true,
                session_id: session_id.clone(),
                signed_in_at: Some(now.timestamp_millis()),
                last_active_at: Some(now.timestamp_millis()),
            },
            900,
            Some(now),
        )?;
        let decoded: UserSessionClaims = JsonWebToken::decode_typed(
            &key,
            &user_tok,
            JsonWebTokenPurpose::UserSession,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )?;
        assert_eq!(decoded.user_id, user_id);
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &user_tok,
            JsonWebTokenPurpose::SsoSignIn,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_err());
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &user_tok,
            JsonWebTokenPurpose::UserSessionSignOut,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_err());

        // Expired token rejected normally, accepted with accept_expired = true
        let after_exp = now + chrono::Duration::seconds(901);
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &user_tok,
            JsonWebTokenPurpose::UserSession,
            DecodeOptions {
                accept_expired: false,
                now: Some(after_exp),
            },
        )
        .is_err());
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &user_tok,
            JsonWebTokenPurpose::UserSession,
            DecodeOptions {
                accept_expired: true,
                now: Some(after_exp),
            },
        )
        .is_ok());

        // 2. All other purposes round-trip & reject cross-purpose confusion
        let sign_out_tok = JsonWebToken::sign_session_sign_out_token(
            &key,
            &SessionSignOutClaims {
                user_id: user_id.clone(),
                session_id: session_id.clone(),
            },
            3600,
            Some(now),
        )?;
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &sign_out_tok,
            JsonWebTokenPurpose::UserSessionSignOut,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_ok());
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &sign_out_tok,
            JsonWebTokenPurpose::UserSession,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_err());

        let sso_tok = JsonWebToken::sign_sso_token(
            &key,
            &SsoSignInClaims {
                user_id: user_id.clone(),
                project_id: Some(project_id.clone()),
                name: "Alice".to_string(),
                email: "alice@example.com".to_string(),
                is_master_admin: false,
                is_general_login: false,
                sso_provider_id: Some(provider_id.clone()),
                sso_provider_type: Some("ProjectSSO".to_string()),
            },
            None,
            Some(now),
        )?;
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &sso_tok,
            JsonWebTokenPurpose::SsoSignIn,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_ok());
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &sso_tok,
            JsonWebTokenPurpose::UserSession,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_err());

        let sp_tok = JsonWebToken::sign_status_page_session_token(
            &key,
            &StatusPageSessionClaims {
                user_id: user_id.clone(),
                email: "reader@example.com".to_string(),
                status_page_id: status_page_id.clone(),
                session_id: session_id.clone(),
            },
            600,
            Some(now),
        )?;
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &sp_tok,
            JsonWebTokenPurpose::StatusPageSession,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_ok());

        let sp_so = JsonWebToken::sign_status_page_sign_out_token(
            &key,
            &StatusPageSignOutClaims {
                status_page_id: status_page_id.clone(),
                user_id: user_id.clone(),
                session_id: session_id.clone(),
            },
            3600,
            Some(now),
        )?;
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &sp_so,
            JsonWebTokenPurpose::StatusPageSessionSignOut,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_ok());

        let dash_tok = JsonWebToken::sign_dashboard_private_user_token(
            &key,
            &DashboardPrivateUserSessionClaims {
                dashboard_id: dashboard_id.clone(),
                user_id: user_id.clone(),
                session_id: session_id.clone(),
            },
            JsonWebTokenPurpose::DashboardPrivateUserSession,
            900,
            Some(now),
        )?;
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &dash_tok,
            JsonWebTokenPurpose::DashboardPrivateUserSession,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_ok());
        assert!(JsonWebToken::sign_dashboard_private_user_token(
            &key,
            &DashboardPrivateUserSessionClaims {
                dashboard_id,
                user_id: user_id.clone(),
                session_id: session_id.clone(),
            },
            JsonWebTokenPurpose::UserSession,
            900,
            Some(now),
        )
        .is_err());

        let form_tok = JsonWebToken::sign_form_private_user_token(
            &key,
            &FormPrivateUserSessionClaims {
                form_id: form_id.clone(),
                user_id: user_id.clone(),
                session_id: session_id.clone(),
            },
            JsonWebTokenPurpose::FormPrivateUserSession,
            900,
            Some(now),
        )?;
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &form_tok,
            JsonWebTokenPurpose::FormPrivateUserSession,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_ok());
        assert!(JsonWebToken::sign_form_private_user_token(
            &key,
            &FormPrivateUserSessionClaims {
                form_id,
                user_id: user_id.clone(),
                session_id: session_id.clone(),
            },
            JsonWebTokenPurpose::Reseller,
            900,
            Some(now),
        )
        .is_err());

        let reseller_tok = JsonWebToken::sign_reseller_token(
            &key,
            &ResellerClaims {
                reseller_id: "reseller-1".to_string(),
            },
            3600,
            Some(now),
        )?;
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &reseller_tok,
            JsonWebTokenPurpose::Reseller,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_ok());

        let confirm_tok = JsonWebToken::sign_project_sso_confirmation_token(
            &key,
            &ProjectSsoConfirmationClaims {
                email: "new@example.com".to_string(),
                name: Some("New User".to_string()),
                kind: "saml".to_string(),
                project_id: project_id.clone(),
                provider_id: provider_id.clone(),
            },
            24 * 3600,
            Some(now),
        )?;
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &confirm_tok,
            JsonWebTokenPurpose::ProjectSsoConfirmation,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_ok());

        // 3. Narrow legacy rolling-upgrade tolerance (no purpose claim)
        let mut legacy_user = Map::new();
        legacy_user.insert("userId".to_string(), Value::String(user_id.clone()));
        legacy_user.insert("sessionId".to_string(), Value::String(session_id.clone()));
        let legacy_user_15m =
            JsonWebToken::sign_json_payload(&key, legacy_user.clone(), 900, Some(now))?;
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &legacy_user_15m,
            JsonWebTokenPurpose::UserSession,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_ok());
        // >15m legacy user token rejected!
        let legacy_user_30d =
            JsonWebToken::sign_json_payload(&key, legacy_user, 30 * 86400, Some(now))?;
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &legacy_user_30d,
            JsonWebTokenPurpose::UserSession,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_err());

        // Legacy SSO token accepted only with valid ssoProviderType
        let mut legacy_sso = Map::new();
        legacy_sso.insert("userId".to_string(), Value::String(user_id.clone()));
        legacy_sso.insert(
            "ssoProviderType".to_string(),
            Value::String("GlobalSSO".to_string()),
        );
        let legacy_sso_tok = JsonWebToken::sign_json_payload(&key, legacy_sso, 86400, Some(now))?;
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &legacy_sso_tok,
            JsonWebTokenPurpose::SsoSignIn,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_ok());

        // Legacy StatusPageSession token accepted when naming statusPageId & sessionId
        let mut legacy_sp = Map::new();
        legacy_sp.insert("statusPageId".to_string(), Value::String(status_page_id));
        legacy_sp.insert("sessionId".to_string(), Value::String(session_id));
        let legacy_sp_tok = JsonWebToken::sign_json_payload(&key, legacy_sp, 900, Some(now))?;
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &legacy_sp_tok,
            JsonWebTokenPurpose::StatusPageSession,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_ok());

        // nbf in the future rejected
        let mut future_nbf = Map::new();
        future_nbf.insert("nbf".to_string(), Value::from(now.timestamp() + 60));
        let nbf_tok = JsonWebToken::sign_json_payload(&key, future_nbf, 600, Some(now))?;
        assert!(JsonWebToken::decode_json_payload(
            &key,
            &nbf_tok,
            DecodeOptions {
                accept_expired: false,
                now: Some(now),
            },
        )
        .is_err());

        Ok(())
    }

    #[test]
    fn cookies_credential_guard_master_admin_2fa_and_totp() -> Result<(), Box<dyn std::error::Error>>
    {
        // Cookies
        let cookies = build_user_session_cookies(&UserSessionCookieInput {
            user_id: "u1",
            email: "a@b.com",
            name: "Alice Smith",
            timezone: Some("America/New_York"),
            is_master_admin: true,
            profile_pic_id: Some("pic-1"),
            access_token: "tok.a.b",
            access_token_ttl_seconds: 900,
            refresh_token: "ref123",
            refresh_token_ttl_seconds: 86400,
            sign_out_token: "so.a.b",
            protocol: HttpProtocol::Https,
        });
        let sign_out_hdr = cookies
            .iter()
            .find(|c| c.name == cookie_names::USER_SIGN_OUT)
            .ok_or("missing sign-out cookie")?
            .to_header_value();
        assert!(sign_out_hdr.contains("HttpOnly"));
        assert!(sign_out_hdr.contains("SameSite=Strict"));
        assert!(sign_out_hdr.contains("Path=/identity/logout"));
        assert!(sign_out_hdr.contains("Secure"));

        let name_hdr = cookies
            .iter()
            .find(|c| c.name == cookie_names::USER_NAME)
            .ok_or("missing user-name")?
            .to_header_value();
        assert!(name_hdr.contains("Alice%20Smith"));

        let removed = build_status_page_sign_out_removal("sp1", HttpProtocol::Http);
        let removed = removed.map(|c| (c.name.clone(), c.path.clone(), c.to_header_value()));
        for ((name, path, header), expected) in removed.iter().zip([
            ("user-sign-out-sp1", "/status-page-identity-api/logout/sp1"),
            ("status-page-master-password-sp1", "/"),
        ]) {
            assert_eq!((name.as_str(), path.as_str()), expected);
            assert!(
                header.contains("1970") && !header.contains("Secure"),
                "{header}"
            );
        }

        let sso = build_project_sso_cookie("p1", "jwt", 3600, HttpProtocol::Https);
        assert!(sso.to_header_value().starts_with("sso-p1=jwt;"));
        let gsso = build_global_sso_cookie("gjwt", 3600, HttpProtocol::Https);
        assert!(gsso.to_header_value().starts_with("global-sso-token=gjwt;"));

        let sp_cookies =
            build_status_page_session_cookies("sp1", "a", "r", "s", 900, 3600, HttpProtocol::Https);
        assert_eq!(sp_cookies.len(), 3);
        assert_eq!(sp_cookies[0].name, "user-token-sp1");
        assert_eq!(sp_cookies[2].path, "/status-page-identity-api/logout/sp1");

        let dash_cookies = build_dashboard_private_user_cookies(
            "d1",
            "a",
            "r",
            "s",
            900,
            3600,
            HttpProtocol::Https,
        );
        assert_eq!(dash_cookies[0].name, "dashboard-private-user-token-d1");
        assert_eq!(dash_cookies[0].path, "/public-dashboard-api");
        assert_eq!(
            dash_cookies[2].path,
            "/public-dashboard-api/private-user/logout/d1"
        );

        let form_cookies =
            build_form_private_user_cookies("f1", "a", "r", "s", 900, 3600, HttpProtocol::Https);
        assert_eq!(form_cookies[0].name, "form-private-user-token-f1");
        assert_eq!(form_cookies[0].path, "/api/form");
        assert_eq!(form_cookies[2].path, "/api/form/private-user/logout/f1");

        assert_eq!(
            cookie_names::status_page_master_password_cookie("sp1"),
            "status-page-master-password-sp1"
        );
        assert_eq!(
            cookie_names::dashboard_master_password_cookie("d1"),
            "dashboard-master-password-d1"
        );

        let parsed = parse_cookie_header("user-token=abc; user-id=u1; empty=");
        assert_eq!(parsed.get("user-token").map(String::as_str), Some("abc"));
        assert_eq!(parsed.get("user-id").map(String::as_str), Some("u1"));

        // SameSite=None forces Secure even on HTTP
        let none_cookie = BuiltCookie::new("x", "y", HttpProtocol::Http).same_site(SameSite::None);
        assert!(none_cookie
            .to_header_value()
            .contains("Secure; SameSite=None"));

        // CredentialGuard
        assert!(!CredentialGuard::is_present_str(None));
        assert!(!CredentialGuard::is_present_str(Some("")));
        assert!(!CredentialGuard::is_present_str(Some("   \t\n")));
        assert!(!CredentialGuard::is_present_str(Some("abc\0def")));
        assert!(CredentialGuard::is_present_str(Some("token-1")));
        assert!(!CredentialGuard::is_present_value(None));
        assert!(!CredentialGuard::is_present_value(Some(&Value::Null)));
        assert!(!CredentialGuard::is_present_value(Some(&Value::String(
            "  ".to_string()
        ))));
        assert!(CredentialGuard::is_present_value(Some(&Value::Bool(true))));
        assert!(CredentialGuard::assert_present(None, "Email", None).is_err());
        assert_eq!(
            CredentialGuard::assert_present(Some("  ok  "), "Email", None)?,
            "ok"
        );
        let a = Some("val".to_string());
        let b: Option<String> = None;
        assert!(CredentialGuard::assert_all_present(&[
            (&a, "A", None),
            (&b, "B", Some("Custom B"))
        ])
        .is_err());

        // A token is good from its nbf until its exp; acceptExpired takes an
        // expired one, and a token with neither is good at any time.
        let at = |seconds: i64| DecodeOptions {
            accept_expired: false,
            now: Utc.timestamp_opt(seconds, 0).single(),
        };
        let times = |key: &str| {
            let mut claims = Map::new();
            claims.insert(key.to_string(), Value::from(100));
            claims
        };
        assert!(JsonWebToken::check_time_claims(&times("nbf"), at(50)).is_err());
        assert!(JsonWebToken::check_time_claims(&times("nbf"), at(150)).is_ok());
        assert!(JsonWebToken::check_time_claims(&times("exp"), at(150)).is_err());
        assert!(JsonWebToken::check_time_claims(&times("exp"), at(50)).is_ok());
        let expired_taken = DecodeOptions {
            accept_expired: true,
            ..at(150)
        };
        assert!(JsonWebToken::check_time_claims(&times("exp"), expired_taken).is_ok());
        assert!(JsonWebToken::check_time_claims(&Map::new(), at(0)).is_ok());

        // Claims are signed only from an object.
        assert!(claim_map_of(Ok(serde_json::json!({ "userId": "u" }))).is_ok());
        assert!(matches!(
            claim_map_of(Ok(Value::Null)),
            Err(AuthError::Internal(_))
        ));

        // MasterAdminTwoFactorRequirement (fail-closed!): the server's switch is
        // read only for a covered master admin, and an outage reading it refuses.
        fn outage() -> Result<bool, AuthError> {
            Err(AuthError::ServiceUnavailable(
                "config unavailable".to_string(),
            ))
        }
        let account = |is_master_admin, enable_two_factor_auth, is_password_generated| {
            TwoFactorRequirementAccount {
                is_master_admin,
                enable_two_factor_auth,
                is_password_generated,
            }
        };
        let regular_user = account(false, false, false);
        let sso_admin = account(true, false, true);
        let own_2fa_user = account(false, true, false);
        let covered_admin = account(true, false, false);
        use MasterAdminTwoFactorRequirement as Requirement;
        let with_outage = |a| Requirement::is_required_of(a, outage);
        assert!(!Requirement::is_covered(sso_admin));
        assert!(!with_outage(regular_user)?);
        assert!(!with_outage(sso_admin)?);
        assert!(with_outage(own_2fa_user)?);
        assert!(with_outage(covered_admin).is_err());
        assert!(Requirement::is_required_of(covered_admin, || Ok(true))?);
        assert!(!Requirement::is_required_of(covered_admin, || Ok(false))?);

        // TOTP & Backup codes
        let secret = generate_totp_secret();
        let code = generate_totp_code(&secret, 1_700_000_000)?;
        assert_eq!(code.len(), 6);
        assert!(verify_totp_code(&secret, &code, 1_700_000_000));
        assert!(verify_totp_code(&secret, &code, 1_700_000_030)); // +1 step skew
        assert!(!verify_totp_code(&secret, "000000", 1_700_000_999));
        assert!(!verify_totp_code(&secret, "bad", 1_700_000_000));

        let codes = generate_backup_codes("user-1", "secret-1");
        assert_eq!(codes.len(), BACKUP_CODE_SET_SIZE);
        assert_eq!(
            hash_backup_code(&codes[0].0, "user-1", "secret-1"),
            codes[0].1
        );
        assert_eq!(generate_opaque_token().len(), 64);

        // Additional edge branches: parse_cookie_header, CredentialGuard arrays/objects/all_present ok,
        // TOTP invalid secret, JWT expired / nbf / zero TTL defaults / bad signature / typed mismatch / missing iat
        let cookies = parse_cookie_header("a=1; ; b=2=3; =empty");
        assert_eq!(cookies.get("a").map(String::as_str), Some("1"));
        assert_eq!(cookies.get("b").map(String::as_str), Some("2=3"));
        assert!(!CredentialGuard::is_present_value(Some(
            &serde_json::json!([])
        )));
        assert!(CredentialGuard::is_present_value(Some(&serde_json::json!(
            [1]
        ))));
        assert!(!CredentialGuard::is_present_value(Some(
            &serde_json::json!({})
        )));
        assert!(CredentialGuard::is_present_value(Some(
            &serde_json::json!({"k":1})
        )));
        CredentialGuard::assert_all_present(&[(&a, "A", None)])?;
        assert!(generate_totp_code("!!!bad-base32!!!", 100).is_err());

        let key = TokenSigningKey::from_encryption_secret(Some("strong-secret-edge-test"));
        let base_t = Utc
            .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
            .single()
            .ok_or("ts")?;
        assert!(
            JsonWebToken::decode_json_payload(&key, "not.a.jwt", DecodeOptions::default()).is_err()
        );
        let uid = Uuid::new_v4().to_string();
        let sid = Uuid::new_v4().to_string();
        let pid = Uuid::new_v4().to_string();
        // Zero TTL falls back to default 15m / 30d
        let t_usr = JsonWebToken::sign_user_login_token(
            &key,
            &UserSessionClaims {
                user_id: uid.clone(),
                email: "e@example.com".to_string(),
                name: "E".to_string(),
                timezone: None,
                is_master_admin: false,
                is_global_login: true,
                session_id: sid.clone(),
                signed_in_at: None,
                last_active_at: None,
            },
            0,
            Some(base_t),
        )?;
        // Expired check
        assert!(JsonWebToken::verify_for_purpose(
            &key,
            &t_usr,
            JsonWebTokenPurpose::UserSession,
            DecodeOptions {
                accept_expired: false,
                now: Some(base_t + chrono::Duration::seconds(1000)),
            }
        )
        .is_err());
        // decode_typed deserialization error
        assert!(JsonWebToken::decode_typed::<ResellerClaims>(
            &key,
            &t_usr,
            JsonWebTokenPurpose::UserSession,
            DecodeOptions {
                accept_expired: false,
                now: Some(base_t)
            }
        )
        .is_err());

        // nbf in future rejected
        let mut nbf_map = Map::new();
        nbf_map.insert("nbf".to_string(), Value::from(base_t.timestamp() + 300));
        let nbf_tok = JsonWebToken::sign_json_payload(&key, nbf_map, 600, Some(base_t))?;
        assert!(JsonWebToken::decode_json_payload(
            &key,
            &nbf_tok,
            DecodeOptions {
                accept_expired: false,
                now: Some(base_t)
            }
        )
        .is_err());

        // Other 0-TTL fallbacks + sso explicit ttl
        let _ = JsonWebToken::sign_sso_token(
            &key,
            &SsoSignInClaims {
                user_id: uid.clone(),
                email: "e@example.com".to_string(),
                project_id: Some(pid.clone()),
                name: "E".to_string(),
                is_master_admin: false,
                is_general_login: false,
                sso_provider_type: Some("project".to_string()),
                sso_provider_id: Some(pid.clone()),
            },
            Some(300),
            Some(base_t),
        )?;
        let _ = JsonWebToken::sign_status_page_session_token(
            &key,
            &StatusPageSessionClaims {
                user_id: uid.clone(),
                email: "e@example.com".to_string(),
                status_page_id: pid.clone(),
                session_id: sid.clone(),
            },
            0,
            Some(base_t),
        )?;
        let _ = JsonWebToken::sign_dashboard_private_user_token(
            &key,
            &DashboardPrivateUserSessionClaims {
                user_id: uid.clone(),
                dashboard_id: pid.clone(),
                session_id: sid.clone(),
            },
            JsonWebTokenPurpose::DashboardPrivateUserSession,
            0,
            Some(base_t),
        )?;
        let _ = JsonWebToken::sign_form_private_user_token(
            &key,
            &FormPrivateUserSessionClaims {
                user_id: uid,
                form_id: pid,
                session_id: sid,
            },
            JsonWebTokenPurpose::FormPrivateUserSession,
            0,
            Some(base_t),
        )?;
        assert!(!lives_at_most(&Map::new(), 900));

        Ok(())
    }
}
