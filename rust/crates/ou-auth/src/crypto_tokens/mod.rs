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

mod cookies;
#[cfg(test)]
mod tests;
mod totp_and_guards;

pub(crate) use cookies::is_cookie_name;
pub use cookies::{
    build_all_cookies_removal, build_dashboard_private_user_cookies,
    build_dashboard_private_user_removal, build_form_private_user_cookies,
    build_form_private_user_removal, build_global_sso_cookie, build_project_sso_cookie,
    build_status_page_session_cookies, build_status_page_session_removal,
    build_status_page_sign_out_removal, build_user_session_cookies, cookie_names,
    cookie_names_in_order, parse_cookie_header, BuiltCookie, SameSite, UserSessionCookieInput,
    USER_DETAIL_COOKIE_TTL_SECONDS,
};
pub use totp_and_guards::{
    generate_backup_codes, generate_opaque_token, generate_totp_secret, hash_backup_code,
    normalize_backup_code, successor_of_refresh_token, totp_code_step, totp_otp_url,
    CredentialGuard, MasterAdminTwoFactorRequirement, TotpAlgorithm, TwoFactorRequirementAccount,
    BACKUP_CODE_ALPHABET, BACKUP_CODE_LENGTH, BACKUP_CODE_SET_SIZE, REPLACED_REFRESH_TOKEN_HOURS,
    SIGN_IN_AUTHENTICATOR_APP_NAME, TOTP_VALIDATION_WINDOW,
};
#[cfg(any(test, feature = "testing"))]
pub use totp_and_guards::{generate_totp_code, generate_totp_code_with};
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

    /// Parses a stored scrypt hash with strict parameter ceilings (`N <= 2^20`, `r <= 32`, `p <= 16`,
    /// and no more than eight times the work of a hash written today).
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
    #[cfg(any(test, feature = "testing"))]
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

    /// Verifies `plain` against a compact self-contained scrypt reseller password hash
    /// (`scrypt:v1:<b64url-16B-salt>:<b64url-32B-dk>`, 76 chars, fitting `varchar(100)`),
    /// or falls back to constant-time comparison for legacy plaintext rows (signalling
    /// `needs_upgrade = true` so callers upgrade on login).
    pub fn hash_reseller_password(plain: &str, secret: &str) -> Result<String, AuthError> {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use base64::Engine as _;
        let mut salt = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut salt);
        let salt_b64 = URL_SAFE_NO_PAD.encode(salt);
        let dk = ou_crypto::scrypt_derive_key(plain, &salt_b64, secret)?;
        Ok(format!(
            "scrypt:v1:{salt_b64}:{}",
            URL_SAFE_NO_PAD.encode(dk)
        ))
    }

    /// Verifies `plain` against a stored reseller password (`scrypt:v1:...` or legacy plaintext).
    /// Returns `(matched, needs_upgrade)`.
    pub fn verify_reseller_password(
        plain: &str,
        stored: &str,
        secret: &str,
        previous_secret: Option<&str>,
    ) -> Result<(bool, bool), AuthError> {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use base64::Engine as _;
        if plain.is_empty() || stored.is_empty() {
            return Ok((false, false));
        }
        if let Some(rest) = stored.strip_prefix("scrypt:v1:") {
            let Some((salt_b64, expected_b64)) = rest.split_once(':') else {
                return Ok((false, false));
            };
            let Ok(expected) = URL_SAFE_NO_PAD.decode(expected_b64) else {
                return Ok((false, false));
            };
            let dk = ou_crypto::scrypt_derive_key(plain, salt_b64, secret)?;
            if ou_crypto::constant_time_eq_bytes(&dk, &expected) {
                return Ok((true, false));
            }
            if let Some(prev) = previous_secret.filter(|p| !p.is_empty() && *p != secret) {
                let dk_prev = ou_crypto::scrypt_derive_key(plain, salt_b64, prev)?;
                if ou_crypto::constant_time_eq_bytes(&dk_prev, &expected) {
                    return Ok((true, true));
                }
            }
            return Ok((false, false));
        }
        let matched = Self::timing_safe_equal(plain, stored);
        Self::spend_single_derivation(plain, secret)?;
        Ok((matched, matched))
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
    /// Keyed credential version tag bound to `Reseller.password` so rotating the reseller
    /// password immediately invalidates existing bearer tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pwv: Option<String>,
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
