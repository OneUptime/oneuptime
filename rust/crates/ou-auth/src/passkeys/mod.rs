//! WebAuthn / Passkeys (`UserWebAuthnService`), pluggable atomic `ChallengeStore`
//! (in-memory & `ou-cache` backends), COSE/authenticatorData/clientDataJSON cryptographic
//! verification, and Mobile Passkey PKCE `S256` hand-off (`MobilePasskeyLoginService`).

use crate::crypto_tokens::{cookie_names, BuiltCookie, SameSite};
use crate::xml_dsig::{extract_public_key_from_der_cert, CertPublicKey};
use crate::{AuthError, HttpProtocol};
use async_trait::async_trait;
use aws_lc_rs::signature::{
    UnparsedPublicKey, ECDSA_P256_SHA256_ASN1, ECDSA_P384_SHA384_ASN1, ED25519,
    RSA_PKCS1_2048_8192_SHA256,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_cache::{AtomicCacheBackend, CacheBackend};
#[cfg(any(test, feature = "testing"))]
use parking_lot::Mutex;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
#[cfg(any(test, feature = "testing"))]
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
#[cfg(any(test, feature = "testing"))]
use std::time::Instant;
use subtle::ConstantTimeEq;
use url::Url;
use uuid::Uuid;

mod cbor_and_mobile;
#[cfg(test)]
mod tests;
mod webauthn;

use cbor_and_mobile::{decode_cbor, CborItem};
pub use cbor_and_mobile::{
    encode_rsa_pkcs1_public_key_der, is_valid_b64url_32, is_valid_pkce_value,
    parse_cose_public_key, MobilePasskeyContext, MobilePasskeyEnrolment,
    MobilePasskeyExchangeRequest, MobilePasskeyLogin, MobilePasskeyRequest,
};
pub use webauthn::{
    generate_passkey_authentication_options, generate_registration_options,
    generate_security_key_authentication_options, generate_webauthn_challenge,
    parse_authenticator_data, verify_authentication_assertion, verify_client_data_json,
    verify_cose_signature, verify_registration_response, AuthenticationAssertionPayload,
    ClientDataJson, CosePublicKey, ParsedAuthenticatorData, RegistrationResponsePayload,
    StoredWebAuthnCredential, UserVerificationPolicy,
};
/// Fixed Relying Party display name.
pub const RP_NAME: &str = "OneUptime";

/// WebAuthn challenge TTL (5 minutes).
pub const WEBAUTHN_CHALLENGE_TTL: Duration = Duration::from_secs(5 * 60);

/// Mobile passkey challenge context TTL (300 seconds).
pub const MOBILE_PASSKEY_CHALLENGE_TTL: Duration = Duration::from_secs(300);

/// Mobile passkey authorization code TTL (120 seconds).
pub const MOBILE_PASSKEY_CODE_TTL: Duration = Duration::from_secs(120);

/// Passkey generic login refusal message (matches `Authentication.ts`).
pub const PASSKEY_LOGIN_ERROR: &str =
    "Unable to sign in with this passkey. Please try again or use your password.";

/// Mobile passkey hand-off error message (matches `MobilePasskeyLoginService.ts`).
pub const MOBILE_PASSKEY_HANDOFF_ERROR: &str =
    "Unable to complete mobile passkey sign-in. Please start again in the app.";

/// What a phone's browser page is told whose passkey options are read already or gone (Node's
/// `MOBILE_PASSKEY_ENROLMENT_EXPIRED_MESSAGE`).
pub const MOBILE_PASSKEY_ENROLMENT_EXPIRED_MESSAGE: &str =
    "This passkey setup has expired or was already used. Return to the app and start again.";

/// Mobile passkey fixed callback scheme.
pub const MOBILE_PASSKEY_CALLBACK_URL: &str = "oneuptime://passkey";

/// Challenge key prefixes matching `UserWebAuthnService.ts` and `MobilePasskeyLoginService.ts`.
pub mod challenge_keys {
    /// Registration challenge key: `webauthn-registration-<userId>`.
    pub fn registration(user_id: &str) -> String {
        format!("webauthn-registration-{user_id}")
    }

    /// 2FA security key login challenge key: `webauthn-security-key-login-<userId>`.
    pub fn security_key_login(user_id: &str) -> String {
        format!("webauthn-security-key-login-{user_id}")
    }

    /// Discoverable passkey login challenge key: `webauthn-passkey-login-<challengeId>`.
    pub fn passkey_login(challenge_id: &str) -> String {
        format!("webauthn-passkey-login-{challenge_id}")
    }

    /// Re-authentication challenge key: `webauthn-reauthentication-<sessionId>`.
    pub fn reauthentication(session_id: &str) -> String {
        format!("webauthn-reauthentication-{session_id}")
    }

    /// Mobile passkey challenge context key: `mobile-passkey-challenge-<s256(challengeId)>`.
    pub fn mobile_passkey_challenge(challenge_id: &str) -> String {
        format!("mobile-passkey-challenge-{}", sha256_b64url(challenge_id))
    }

    /// Mobile passkey one-time code key: `mobile-passkey-code-<s256(code)>`.
    pub fn mobile_passkey_code(code: &str) -> String {
        format!("mobile-passkey-code-{}", sha256_b64url(code))
    }

    /// The options of a passkey set up from the mobile app:
    /// `mobile-passkey-enrolment-<s256(handOffId)>`.
    pub fn mobile_passkey_enrolment(hand_off_id: &str) -> String {
        format!("mobile-passkey-enrolment-{}", sha256_b64url(hand_off_id))
    }

    /// The code an authenticator app showed in a step of 30 seconds, once it
    /// is used: `used-authenticator-code-<appId>-<step>`.
    pub fn used_authenticator_code(app_id: &str, step: u64) -> String {
        format!("used-authenticator-code-{app_id}-{step}")
    }

    /// SHA-256 base64url (no padding) matching `MobilePasskeyLoginService.hash`.
    pub fn sha256_b64url(value: &str) -> String {
        ou_crypto::sha256_base64url(value.as_bytes())
    }
}

// ============================================================================
// 1. Relying Party Configuration & Origin Assertion
// ============================================================================

/// WebAuthn Relying Party configuration derived from `HTTP_PROTOCOL` and `HOST`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelyingPartyConfig {
    /// Display name (`"OneUptime"`).
    pub rp_name: String,
    /// Bare hostname with no port or brackets (e.g. `"oneuptime.example.com"` or `"::1"`).
    pub rp_id: String,
    /// Exact origin (`"{protocol}://{host}"`, e.g. `"https://oneuptime.example.com:8443"`).
    pub origin: String,
    /// Protocol (`Http` or `Https`).
    pub protocol: HttpProtocol,
}

impl RelyingPartyConfig {
    /// Builds Relying Party settings from `protocol` and `host` authority string.
    pub fn from_host(protocol: HttpProtocol, host: &str) -> Result<Self, AuthError> {
        let raw_url = format!("{}{}", protocol.as_prefix(), host.trim());
        // An http(s) URL that parses always has a host.
        let parsed = Url::parse(&raw_url)
            .ok()
            .filter(|u| u.host_str().is_some())
            .ok_or_else(|| AuthError::BadData(format!("Invalid host authority: '{host}'")))?;
        let raw_host = parsed.host_str().unwrap_or_default();
        let rp_id = raw_host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(raw_host)
            .to_ascii_lowercase();
        let origin = parsed.origin().ascii_serialization();
        Ok(Self {
            rp_name: RP_NAME.to_string(),
            rp_id,
            origin,
            protocol,
        })
    }
}

/// Strictly asserts the HTTP `Origin` header equals the configured WebAuthn origin.
pub fn assert_passkey_origin(
    origin_header: Option<&str>,
    expected_origin: &str,
) -> Result<(), AuthError> {
    match origin_header {
        Some(actual) if actual == expected_origin => Ok(()),
        _ => Err(AuthError::BadData(PASSKEY_LOGIN_ERROR.to_string())),
    }
}

/// What the challenge's id follows in the cookie of a sign-in the mobile app started.
const MOBILE_SIGN_IN: &str = "mobile.";

/// Builds the `oneuptime-passkey-login` HttpOnly `SameSite=Strict` challenge-binding cookie.
pub fn build_passkey_login_cookie(
    challenge_id: &str,
    is_mobile: bool,
    protocol: HttpProtocol,
) -> BuiltCookie {
    let started_by = if is_mobile { MOBILE_SIGN_IN } else { "" };
    let value = format!("{started_by}{challenge_id}");
    BuiltCookie::new(cookie_names::PASSKEY_LOGIN, value, protocol)
        .http_only(true)
        .same_site(SameSite::Strict)
        .max_age(WEBAUTHN_CHALLENGE_TTL.as_secs() as i64)
}

/// The challenge a [`build_passkey_login_cookie`] cookie is bound to, and whether the mobile app
/// started the sign-in.
pub fn read_passkey_login_cookie(value: &str) -> (&str, bool) {
    match value.strip_prefix(MOBILE_SIGN_IN) {
        Some(challenge_id) => (challenge_id, true),
        None => (value, false),
    }
}

// ============================================================================
// 2. Pluggable Atomic ChallengeStore Trait (In-Memory & `ou-cache` Backends)
// ============================================================================

/// Atomic challenge, one-time code, and replay-claim storage abstraction.
#[async_trait]
pub trait ChallengeStore: Send + Sync + std::fmt::Debug {
    /// Stores `value` at `key` with TTL (overwriting any previous entry).
    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), AuthError>;

    /// Atomically stores `value` at `key` ONLY if no unexpired entry exists (`SET NX EX`).
    /// Returns `Ok(true)` if inserted, `Ok(false)` if already present.
    async fn set_nx(&self, key: &str, value: String, ttl: Duration) -> Result<bool, AuthError>;

    /// Reads `key` and leaves it in place (`GET`). Returns `None` if missing/expired.
    async fn get(&self, key: &str) -> Result<Option<String>, AuthError>;

    /// Atomically reads and deletes `key` (`GET` + `DEL`). Returns `None` if missing/expired.
    async fn take(&self, key: &str) -> Result<Option<String>, AuthError>;

    /// Atomically reads `key` and deletes it ONLY if its JSON object contains every
    /// `(field, expected_value)` pair (leaving the entry intact on mismatch).
    async fn take_if_json_matches(
        &self,
        key: &str,
        expected: &[(&str, &str)],
    ) -> Result<Option<String>, AuthError>;

    /// Atomically deletes `key` ONLY if its value is exactly `expected`
    /// (`GlobalCache.deleteKeyIfValue`). Returns whether it was deleted.
    async fn take_if_equals(&self, key: &str, expected: &str) -> Result<bool, AuthError>;
}

#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Clone)]
struct MemEntry {
    value: String,
    expires_at: Instant,
}

/// In-memory atomic `ChallengeStore` suitable for single-node deployments and unit tests.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Default, Clone)]
pub struct InMemoryChallengeStore {
    entries: Arc<Mutex<HashMap<String, MemEntry>>>,
}

#[cfg(any(test, feature = "testing"))]
impl InMemoryChallengeStore {
    /// Creates an empty in-memory challenge store.
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(any(test, feature = "testing"))]
#[async_trait]
impl ChallengeStore for InMemoryChallengeStore {
    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), AuthError> {
        let mut guard = self.entries.lock();
        guard.insert(
            key.to_string(),
            MemEntry {
                value,
                expires_at: Instant::now() + ttl,
            },
        );
        Ok(())
    }

    async fn set_nx(&self, key: &str, value: String, ttl: Duration) -> Result<bool, AuthError> {
        let mut guard = self.entries.lock();
        let now = Instant::now();
        if let Some(existing) = guard.get(key) {
            if now < existing.expires_at {
                return Ok(false);
            }
        }
        guard.insert(
            key.to_string(),
            MemEntry {
                value,
                expires_at: now + ttl,
            },
        );
        Ok(true)
    }

    async fn get(&self, key: &str) -> Result<Option<String>, AuthError> {
        let guard = self.entries.lock();
        let live = guard
            .get(key)
            .filter(|entry| Instant::now() < entry.expires_at);
        Ok(live.map(|entry| entry.value.clone()))
    }

    async fn take(&self, key: &str) -> Result<Option<String>, AuthError> {
        let mut guard = self.entries.lock();
        let Some(entry) = guard.remove(key) else {
            return Ok(None);
        };
        if Instant::now() >= entry.expires_at {
            return Ok(None);
        }
        Ok(Some(entry.value))
    }

    async fn take_if_json_matches(
        &self,
        key: &str,
        expected: &[(&str, &str)],
    ) -> Result<Option<String>, AuthError> {
        let mut guard = self.entries.lock();
        let now = Instant::now();
        let Some(entry) = guard.get(key) else {
            return Ok(None);
        };
        if now >= entry.expires_at {
            guard.remove(key);
            return Ok(None);
        }
        if !json_matches_expected(&entry.value, expected) {
            return Ok(None);
        }
        Ok(guard.remove(key).map(|e| e.value))
    }

    async fn take_if_equals(&self, key: &str, expected: &str) -> Result<bool, AuthError> {
        let mut guard = self.entries.lock();
        let is_held = guard
            .get(key)
            .is_some_and(|entry| Instant::now() < entry.expires_at && entry.value == expected);
        if is_held {
            guard.remove(key);
        }
        Ok(is_held)
    }
}

/// `ou-cache` backed `ChallengeStore` supporting both `LocalCacheBackend` and `ValkeyCacheBackend`.
///
/// Each read that decides a write is one step on the backend (Node's `SET NX`,
/// `GET`+`DEL` script and `deleteKeyIfValue`), so that while Node's servers and
/// this one share a Valkey - during a rolling update - two of them answering one
/// challenge at once cannot both take it.
#[derive(Clone)]
pub struct CacheChallengeStore<C> {
    backend: Arc<C>,
}

impl<C: std::fmt::Debug> std::fmt::Debug for CacheChallengeStore<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CacheChallengeStore")
            .field("backend", &self.backend)
            .finish()
    }
}

impl<C> CacheChallengeStore<C> {
    /// Wraps an `ou-cache` backend implementing `CacheBackend + AtomicCacheBackend`.
    pub fn new(backend: Arc<C>) -> Self {
        Self { backend }
    }
}

#[async_trait]
impl<C> ChallengeStore for CacheChallengeStore<C>
where
    C: CacheBackend + AtomicCacheBackend + std::fmt::Debug + Send + Sync + 'static,
{
    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), AuthError> {
        self.backend.set(key, value, ttl).await?;
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Option<String>, AuthError> {
        Ok(self.backend.get(key).await?)
    }

    async fn set_nx(&self, key: &str, value: String, ttl: Duration) -> Result<bool, AuthError> {
        Ok(self.backend.set_if_absent(key, value, ttl).await?)
    }

    async fn take(&self, key: &str) -> Result<Option<String>, AuthError> {
        Ok(self.backend.take(key).await?)
    }

    /// Read, then taken only if it still holds what was read - one step on
    /// the backend - so a take that came between, by any server, leaves this
    /// one nothing; on a mismatch it is left as it is.
    async fn take_if_json_matches(
        &self,
        key: &str,
        expected: &[(&str, &str)],
    ) -> Result<Option<String>, AuthError> {
        let Some(val) = self.backend.get(key).await? else {
            return Ok(None);
        };
        if !json_matches_expected(&val, expected) {
            return Ok(None);
        }
        let is_taken = self.backend.delete_if_value(key, &val).await?;
        Ok(is_taken.then_some(val))
    }

    async fn take_if_equals(&self, key: &str, expected: &str) -> Result<bool, AuthError> {
        Ok(self.backend.delete_if_value(key, expected).await?)
    }
}

/// Fail-closed test double that always returns `503 ServiceUnavailable`.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Clone, Default)]
pub struct FailingChallengeStore;

#[cfg(any(test, feature = "testing"))]
#[async_trait]
impl ChallengeStore for FailingChallengeStore {
    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), AuthError> {
        Err(AuthError::ServiceUnavailable(
            "Challenge store unavailable.".to_string(),
        ))
    }

    async fn set_nx(&self, _key: &str, _value: String, _ttl: Duration) -> Result<bool, AuthError> {
        Err(AuthError::ServiceUnavailable(
            "Challenge store unavailable.".to_string(),
        ))
    }

    async fn get(&self, _key: &str) -> Result<Option<String>, AuthError> {
        Err(AuthError::ServiceUnavailable(
            "Challenge store unavailable.".to_string(),
        ))
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, AuthError> {
        Err(AuthError::ServiceUnavailable(
            "Challenge store unavailable.".to_string(),
        ))
    }

    async fn take_if_json_matches(
        &self,
        _key: &str,
        _expected: &[(&str, &str)],
    ) -> Result<Option<String>, AuthError> {
        Err(AuthError::ServiceUnavailable(
            "Challenge store unavailable.".to_string(),
        ))
    }

    async fn take_if_equals(&self, _key: &str, _expected: &str) -> Result<bool, AuthError> {
        Err(AuthError::ServiceUnavailable(
            "Challenge store unavailable.".to_string(),
        ))
    }
}

fn json_matches_expected(raw: &str, expected: &[(&str, &str)]) -> bool {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    expected.iter().all(|(k, v)| {
        map.get(*k)
            .and_then(Value::as_str)
            .is_some_and(|actual| bool::from(actual.as_bytes().ct_eq(v.as_bytes())))
    })
}
