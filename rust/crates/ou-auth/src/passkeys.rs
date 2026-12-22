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
use parking_lot::Mutex;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use url::Url;
use uuid::Uuid;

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

/// Builds the `oneuptime-passkey-login` HttpOnly `SameSite=Strict` challenge-binding cookie.
pub fn build_passkey_login_cookie(challenge_id: &str, protocol: HttpProtocol) -> BuiltCookie {
    BuiltCookie::new(cookie_names::PASSKEY_LOGIN, challenge_id, protocol)
        .http_only(true)
        .same_site(SameSite::Strict)
        .max_age(WEBAUTHN_CHALLENGE_TTL.as_secs() as i64)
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

#[derive(Debug, Clone)]
struct MemEntry {
    value: String,
    expires_at: Instant,
}

/// In-memory atomic `ChallengeStore` suitable for single-node deployments and unit tests.
#[derive(Debug, Default, Clone)]
pub struct InMemoryChallengeStore {
    entries: Arc<Mutex<HashMap<String, MemEntry>>>,
}

impl InMemoryChallengeStore {
    /// Creates an empty in-memory challenge store.
    pub fn new() -> Self {
        Self::default()
    }
}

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
#[derive(Debug, Clone, Default)]
pub struct FailingChallengeStore;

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

// ============================================================================
// 3. WebAuthn Policies, AuthenticatorData, COSE Keys & Assertion Verification
// ============================================================================

/// WebAuthn `userVerification` policy matching `UserWebAuthnService.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UserVerificationPolicy {
    /// Required (discoverable passwordless passkeys: UV flag MUST be set).
    Required,
    /// Preferred (2FA security keys: UV flag optional so Touch ID in clamshell / plain USB keys work).
    Preferred,
}

impl UserVerificationPolicy {
    /// Returns `true` iff the authenticator's UV flag (0x04) must be set.
    pub const fn requires_uv(self) -> bool {
        matches!(self, Self::Required)
    }

    /// Exact WebAuthn string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Preferred => "preferred",
        }
    }
}

/// Stored WebAuthn credential (security key or discoverable passkey).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredWebAuthnCredential {
    /// Database row ID.
    pub id: String,
    /// Owning user UUID.
    pub user_id: String,
    /// Base64url-encoded credential ID.
    pub credential_id: String,
    /// Raw COSE public key bytes (base64url encoded for serialization).
    pub public_key_cose_b64: String,
    /// Last verified signature counter.
    pub counter: u32,
    /// Whether this credential is a discoverable passkey (`true`) or 2FA security key (`false`).
    pub is_passkey: bool,
    /// Human-readable label.
    pub name: String,
    /// Optional authenticator transports (`usb`, `nfc`, `ble`, `internal`, `hybrid`, etc.).
    pub transports: Vec<String>,
}

/// Decoded WebAuthn `clientDataJSON`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientDataJson {
    /// Ceremony type: `"webauthn.create"` or `"webauthn.get"`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Base64url-encoded challenge.
    pub challenge: String,
    /// Origin reported by the browser.
    pub origin: String,
    /// Whether the prompt ran in a frame of another site (not judged).
    #[serde(default)]
    pub cross_origin: Option<bool>,
}

/// Parsed WebAuthn authenticator data flags and attested credential data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAuthenticatorData {
    /// SHA-256 of RP ID (32 bytes).
    pub rp_id_hash: [u8; 32],
    /// Raw flags byte.
    pub flags: u8,
    /// User Present (bit 0).
    pub user_present: bool,
    /// User Verified (bit 2).
    pub user_verified: bool,
    /// Attested Credential Data included (bit 6).
    pub has_attested_credential_data: bool,
    /// Signature counter (big-endian u32).
    pub sign_count: u32,
    /// Attested credential ID (when `AT` bit is set).
    pub credential_id: Option<Vec<u8>>,
    /// Raw COSE public key bytes (when `AT` bit is set).
    pub credential_public_key_cose: Option<Vec<u8>>,
}

/// Decoded COSE public key supported by OneUptime WebAuthn verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CosePublicKey {
    /// ES256 (ECDSA P-256 + SHA-256), uncompressed SEC1 point (`0x04 || x || y`).
    Es256 { uncompressed_point: Vec<u8> },
    /// RS256 (RSASSA-PKCS1-v1_5 + SHA-256), DER-encoded PKCS#1 `RSAPublicKey`.
    Rs256 { pkcs1_der: Vec<u8> },
    /// EdDSA (Ed25519), 32-byte public key.
    Ed25519 { public_key: Vec<u8> },
}

/// WebAuthn registration response payload from the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationResponsePayload {
    /// Base64url-encoded credential ID.
    pub id: String,
    /// Base64url-encoded `clientDataJSON`.
    pub client_data_json_b64: String,
    /// Base64url-encoded `authenticatorData`: the `authData` of the browser's `attestationObject`.
    pub authenticator_data_b64: String,
    /// Optional base64url-encoded CBOR `attestationObject` for attestation
    /// statement verification (`none`, `packed`, `fido-u2f`, #13891).
    pub attestation_object_b64: Option<String>,
    /// Optional transports reported by the authenticator.
    pub transports: Vec<String>,
}

/// WebAuthn authentication assertion payload from the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticationAssertionPayload {
    /// Base64url-encoded credential ID.
    pub id: String,
    /// Base64url-encoded `clientDataJSON`.
    pub client_data_json_b64: String,
    /// Base64url-encoded `authenticatorData`.
    pub authenticator_data_b64: String,
    /// Base64url-encoded assertion signature.
    pub signature_b64: String,
    /// Optional base64url-encoded `userHandle` (required for discoverable passkeys).
    pub user_handle_b64: Option<String>,
}

/// Backup eligible (`authenticatorData` flags, bit 3).
const FLAG_BACKUP_ELIGIBLE: u8 = 0x08;
/// Backed up (bit 4).
const FLAG_BACKED_UP: u8 = 0x10;

impl RegistrationResponsePayload {
    /// The browser's `RegistrationResponseJSON`, as `WebAuthn.register`
    /// posts it, held to what `verifyRegistrationResponse` asks of it before
    /// it verifies anything: an `id` that is its own `rawId`, `type`
    /// `public-key`, the response's `clientDataJSON` as base64url text, a
    /// `tokenBinding` with a known status when there is one, an
    /// `attestationObject` whose `authData` is a byte string
    /// (`decodeAttestationObject`), and no claim to be backed up by a key
    /// that cannot be (`parseBackupFlags`). `None` for anything else.
    pub fn from_browser_json(credential: &Value) -> Option<Self> {
        let id = browser_credential_id(credential)?;
        let response = &credential["response"];
        let client_data_json_b64 = base64url_text(&response["clientDataJSON"])?;
        let attestation_object_b64 = base64url_text(&response["attestationObject"])?;
        let attestation_object = URL_SAFE_NO_PAD.decode(&attestation_object_b64).ok()?;
        let auth_data = attested_authenticator_data(&attestation_object)?;
        let well_formed = token_binding_is_known(&client_data_json_b64, "not-supported")
            && backup_flags_are_possible(&auth_data);
        let transports = response["transports"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        well_formed.then(|| Self {
            id,
            client_data_json_b64,
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(auth_data),
            attestation_object_b64: Some(attestation_object_b64),
            transports,
        })
    }
}

impl AuthenticationAssertionPayload {
    /// The browser's `AuthenticationResponseJSON`, as `WebAuthn.authenticate`
    /// posts it, held to what `verifyAuthenticationResponse` insists on
    /// before it verifies anything: an `id` that is its own `rawId`, `type`
    /// `public-key`, the response's `clientDataJSON`, `authenticatorData`
    /// and `signature` as base64url text, a `userHandle` that is text when
    /// there is one, a `tokenBinding` with a known status when there is one,
    /// and no claim to be backed up by a key that cannot be. `None` for
    /// anything else.
    pub fn from_browser_json(credential: &Value) -> Option<Self> {
        let id = browser_credential_id(credential)?;
        let response = &credential["response"];
        let client_data_json_b64 = base64url_text(&response["clientDataJSON"])?;
        let authenticator_data_b64 = base64url_text(&response["authenticatorData"])?;
        let signature_b64 = base64url_text(&response["signature"])?;
        let user_handle = &response["userHandle"];
        // Data that is not base64url is left for the verification to refuse.
        let auth_data = URL_SAFE_NO_PAD
            .decode(&authenticator_data_b64)
            .unwrap_or_default();
        let well_formed = (is_falsy(user_handle) || user_handle.is_string())
            && token_binding_is_known(&client_data_json_b64, "notSupported")
            && backup_flags_are_possible(&auth_data);
        well_formed.then(|| Self {
            id,
            client_data_json_b64,
            authenticator_data_b64,
            signature_b64,
            user_handle_b64: base64url_text(user_handle).filter(|handle| !handle.is_empty()),
        })
    }
}

/// A browser credential's `id`, when it is there and is its own `rawId`
/// (what base64url-encoded means to simplewebauthn), and its `type` is
/// `public-key`.
fn browser_credential_id(credential: &Value) -> Option<String> {
    let id = credential["id"].as_str().filter(|id| !id.is_empty())?;
    let is_key = credential["rawId"].as_str() == Some(id)
        && credential["type"].as_str() == Some("public-key");
    is_key.then(|| id.to_string())
}

/// `value` as base64url text without padding, when it is text.
fn base64url_text(value: &Value) -> Option<String> {
    value.as_str().map(|text| text.replace('=', ""))
}

/// JavaScript's falsiness, for the values a JSON body holds.
fn is_falsy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Bool(true) | Value::Array(_) | Value::Object(_) => false,
    }
}

/// Whether the client data's `tokenBinding`, when it has one, is an object
/// whose status is `present`, `supported` or `not_supported` (simplewebauthn
/// spells that one `not-supported` for a registration, `notSupported` for an
/// assertion). Client data that cannot be read is left for the verification
/// to refuse.
fn token_binding_is_known(client_data_json_b64: &str, not_supported: &str) -> bool {
    let client_data: Value = URL_SAFE_NO_PAD
        .decode(client_data_json_b64)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    let binding = &client_data["tokenBinding"];
    is_falsy(binding)
        || binding["status"]
            .as_str()
            .is_some_and(|status| ["present", "supported", not_supported].contains(&status))
}

/// `parseBackupFlags`: a key that cannot be backed up (`BE` clear) never
/// says it was (`BS`). Authenticator data too short to hold flags is left
/// for the verification to refuse.
fn backup_flags_are_possible(auth_data: &[u8]) -> bool {
    let flags = auth_data.get(32).copied().unwrap_or_default();
    flags & FLAG_BACKED_UP == 0 || flags & FLAG_BACKUP_ELIGIBLE != 0
}

/// The authenticator data a browser's `attestationObject` carries
/// (`decodeAttestationObject`): the byte string under `authData` in the CBOR
/// map it is.
fn attested_authenticator_data(attestation_object: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0;
    let CborItem::Map(entries) = decode_cbor(attestation_object, &mut pos).ok()? else {
        return None;
    };
    entries.into_iter().find_map(|entry| match entry {
        (CborItem::Text(key), CborItem::Bytes(auth_data)) if key == "authData" => Some(auth_data),
        _ => None,
    })
}

/// Generates a random 32-byte base64url WebAuthn challenge.
pub fn generate_webauthn_challenge() -> String {
    let mut buf = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

/// Generates WebAuthn registration options JSON and stores the challenge for 5 minutes.
pub async fn generate_registration_options(
    store: &dyn ChallengeStore,
    rp: &RelyingPartyConfig,
    user_id: &str,
    user_email: &str,
    user_name: &str,
    is_passkey: bool,
    existing_credentials: &[StoredWebAuthnCredential],
) -> Result<(Value, String), AuthError> {
    let challenge = generate_webauthn_challenge();
    let policy = if is_passkey {
        UserVerificationPolicy::Required
    } else {
        UserVerificationPolicy::Preferred
    };
    let stored = json!({
        "challenge": challenge,
        "requireUserVerification": policy.requires_uv(),
        "isPasskey": is_passkey,
    });
    store
        .set(
            &challenge_keys::registration(user_id),
            stored.to_string(),
            WEBAUTHN_CHALLENGE_TTL,
        )
        .await?;

    let exclude_credentials: Vec<Value> = existing_credentials
        .iter()
        .map(|c| {
            let mut obj = json!({
                "id": c.credential_id,
                "type": "public-key",
            });
            if !c.transports.is_empty() {
                obj["transports"] = json!(c.transports);
            }
            obj
        })
        .collect();

    let options = json!({
        "challenge": challenge,
        "rp": { "name": rp.rp_name, "id": rp.rp_id },
        "user": {
            "id": URL_SAFE_NO_PAD.encode(user_id.as_bytes()),
            "name": user_email,
            "displayName": user_name,
        },
        "pubKeyCredParams": [
            { "type": "public-key", "alg": -7 },
            { "type": "public-key", "alg": -257 },
            { "type": "public-key", "alg": -8 }
        ],
        "timeout": 300_000,
        "excludeCredentials": exclude_credentials,
        "authenticatorSelection": {
            "residentKey": if is_passkey { "required" } else { "discouraged" },
            "userVerification": policy.as_str(),
        },
        "attestation": "none",
    });

    Ok((options, challenge))
}

/// Verifies a WebAuthn registration response against the stored single-use challenge.
pub async fn verify_registration_response(
    store: &dyn ChallengeStore,
    rp: &RelyingPartyConfig,
    user_id: &str,
    payload: &RegistrationResponsePayload,
) -> Result<(Vec<u8>, Vec<u8>, u32, bool), AuthError> {
    let raw_challenge = store
        .take(&challenge_keys::registration(user_id))
        .await?
        .ok_or_else(|| {
            AuthError::BadData(
                "Registration challenge has expired or was not found. Please try again."
                    .to_string(),
            )
        })?;
    let challenge_obj: Value = serde_json::from_str(&raw_challenge)
        .map_err(|_| AuthError::BadData("Invalid stored registration challenge.".to_string()))?;
    let expected_challenge = challenge_obj["challenge"]
        .as_str()
        .ok_or_else(|| AuthError::BadData("Missing challenge value.".to_string()))?;
    let require_uv = challenge_obj["requireUserVerification"]
        .as_bool()
        .unwrap_or(false);
    let is_passkey = challenge_obj["isPasskey"].as_bool().unwrap_or(false);

    let client_data_bytes = URL_SAFE_NO_PAD
        .decode(&payload.client_data_json_b64)
        .map_err(|_| AuthError::BadData("Invalid clientDataJSON encoding.".to_string()))?;
    verify_client_data_json(
        &client_data_bytes,
        "webauthn.create",
        expected_challenge,
        &rp.origin,
    )?;

    let auth_data_bytes = URL_SAFE_NO_PAD
        .decode(&payload.authenticator_data_b64)
        .map_err(|_| AuthError::BadData("Invalid authenticatorData encoding.".to_string()))?;
    let auth_data = parse_authenticator_data(&auth_data_bytes)?;
    verify_auth_data_flags(&auth_data, &rp.rp_id, require_uv)?;

    // The parser sets both from the attested credential data, or neither.
    let (cred_id, cose_bytes) = auth_data
        .credential_id
        .zip(auth_data.credential_public_key_cose)
        .ok_or_else(|| AuthError::BadData("Missing attested credential ID.".to_string()))?;
    // Validate COSE key parses cleanly right at registration time.
    let cose_key = parse_cose_public_key(&cose_bytes)?;

    let expected_id_b64 = URL_SAFE_NO_PAD.encode(&cred_id);
    if expected_id_b64 != payload.id {
        return Err(AuthError::BadData(
            "Credential ID does not match attested credential data.".to_string(),
        ));
    }

    // Verify attestation statement (`none`, `packed` self/x5c, `fido-u2f`) when
    // an `attestationObject` was supplied (#13891).
    if let Some(att_b64) = payload.attestation_object_b64.as_deref() {
        let att_bytes = URL_SAFE_NO_PAD
            .decode(att_b64)
            .map_err(|_| AuthError::BadData("Invalid attestationObject encoding.".to_string()))?;
        verify_attestation_object(
            &att_bytes,
            &auth_data_bytes,
            &client_data_bytes,
            &auth_data.rp_id_hash,
            &cred_id,
            &cose_key,
        )?;
    }

    Ok((cred_id, cose_bytes, auth_data.sign_count, is_passkey))
}

/// Verifies a CBOR WebAuthn `attestationObject` (`fmt`, `authData`, `attStmt`)
/// for `"none"`, `"packed"` (self-attestation & `x5c` full attestation), and
/// `"fido-u2f"` (W3C WebAuthn Level 2 §8, #13891).
fn verify_attestation_object(
    att_obj_bytes: &[u8],
    expected_auth_data: &[u8],
    client_data_bytes: &[u8],
    rp_id_hash: &[u8; 32],
    cred_id: &[u8],
    cose_key: &CosePublicKey,
) -> Result<(), AuthError> {
    let mut pos = 0;
    let CborItem::Map(entries) = decode_cbor(att_obj_bytes, &mut pos)? else {
        return Err(AuthError::BadData(
            "Invalid attestationObject: expected CBOR map.".to_string(),
        ));
    };
    if pos != att_obj_bytes.len() {
        return Err(AuthError::BadData(
            "Invalid attestationObject: trailing bytes after CBOR map.".to_string(),
        ));
    }

    let mut fmt: Option<&str> = None;
    let mut att_stmt: Option<&[(CborItem, CborItem)]> = None;
    let mut auth_data: Option<&[u8]> = None;

    for (k, v) in &entries {
        if let CborItem::Text(key) = k {
            match key.as_str() {
                "fmt" => {
                    if let CborItem::Text(s) = v {
                        fmt = Some(s.as_str());
                    }
                }
                "attStmt" => {
                    if let CborItem::Map(m) = v {
                        att_stmt = Some(m.as_slice());
                    }
                }
                "authData" => {
                    if let CborItem::Bytes(b) = v {
                        auth_data = Some(b.as_slice());
                    }
                }
                _ => {}
            }
        }
    }

    let fmt = fmt.ok_or_else(|| {
        AuthError::BadData("Invalid attestationObject: missing 'fmt'.".to_string())
    })?;
    let att_stmt = att_stmt.ok_or_else(|| {
        AuthError::BadData("Invalid attestationObject: missing 'attStmt'.".to_string())
    })?;
    let obj_auth_data = auth_data.ok_or_else(|| {
        AuthError::BadData("Invalid attestationObject: missing 'authData'.".to_string())
    })?;
    if obj_auth_data != expected_auth_data {
        return Err(AuthError::BadData(
            "attestationObject authData does not match authenticatorData.".to_string(),
        ));
    }

    let client_data_hash = Sha256::digest(client_data_bytes);

    match fmt {
        "none" => {
            if !att_stmt.is_empty() {
                return Err(AuthError::BadData(
                    "Invalid 'none' attestation statement: expected empty map.".to_string(),
                ));
            }
            Ok(())
        }
        "packed" => {
            verify_packed_attestation(att_stmt, expected_auth_data, &client_data_hash, cose_key)
        }
        "fido-u2f" => {
            verify_fido_u2f_attestation(att_stmt, rp_id_hash, &client_data_hash, cred_id, cose_key)
        }
        other => Err(AuthError::BadData(format!(
            "Unsupported WebAuthn attestation format: '{other}'."
        ))),
    }
}

fn cbor_map_get<'a>(entries: &'a [(CborItem, CborItem)], name: &str) -> Option<&'a CborItem> {
    entries.iter().find_map(|(k, v)| match k {
        CborItem::Text(key) if key == name => Some(v),
        _ => None,
    })
}

fn verify_packed_attestation(
    att_stmt: &[(CborItem, CborItem)],
    auth_data_bytes: &[u8],
    client_data_hash: &[u8],
    cose_key: &CosePublicKey,
) -> Result<(), AuthError> {
    if cbor_map_get(att_stmt, "ecdaaKeyId").is_some() {
        return Err(AuthError::BadData(
            "ECDAA packed attestation is not supported.".to_string(),
        ));
    }
    let alg = match cbor_map_get(att_stmt, "alg") {
        Some(CborItem::Int(v)) => *v,
        _ => {
            return Err(AuthError::BadData(
                "Invalid 'packed' attestation: missing integer 'alg'.".to_string(),
            ));
        }
    };
    let sig = match cbor_map_get(att_stmt, "sig") {
        Some(CborItem::Bytes(b)) if !b.is_empty() => b.as_slice(),
        _ => {
            return Err(AuthError::BadData(
                "Invalid 'packed' attestation: missing 'sig' bytes.".to_string(),
            ));
        }
    };

    let mut signed_data = Vec::with_capacity(auth_data_bytes.len() + client_data_hash.len());
    signed_data.extend_from_slice(auth_data_bytes);
    signed_data.extend_from_slice(client_data_hash);

    if let Some(x5c_item) = cbor_map_get(att_stmt, "x5c") {
        let CborItem::Array(certs) = x5c_item else {
            return Err(AuthError::BadData(
                "Invalid 'packed' attestation: 'x5c' must be an array.".to_string(),
            ));
        };
        let leaf_der = match certs.first() {
            Some(CborItem::Bytes(der)) if !der.is_empty() => der.as_slice(),
            _ => {
                return Err(AuthError::BadData(
                    "Invalid 'packed' attestation: 'x5c' must contain a leaf certificate."
                        .to_string(),
                ));
            }
        };
        for cert in certs {
            if !matches!(cert, CborItem::Bytes(b) if !b.is_empty()) {
                return Err(AuthError::BadData(
                    "Invalid 'packed' attestation: malformed certificate in 'x5c'.".to_string(),
                ));
            }
        }
        let cert_key = extract_public_key_from_der_cert(leaf_der)?;
        let verified = match (alg, &cert_key) {
            (-7, CertPublicKey::EcdsaP256 { point }) => {
                UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
                    .verify(&signed_data, sig)
                    .is_ok()
            }
            (-35, CertPublicKey::EcdsaP384 { point }) => {
                UnparsedPublicKey::new(&ECDSA_P384_SHA384_ASN1, point)
                    .verify(&signed_data, sig)
                    .is_ok()
            }
            (-257, CertPublicKey::Rsa { pkcs1_der }) => {
                UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, pkcs1_der)
                    .verify(&signed_data, sig)
                    .is_ok()
            }
            (-8, CertPublicKey::Ed25519 { public_key }) => {
                UnparsedPublicKey::new(&ED25519, public_key)
                    .verify(&signed_data, sig)
                    .is_ok()
            }
            _ => false,
        };
        if !verified {
            return Err(AuthError::BadData(
                "WebAuthn 'packed' x5c attestation signature verification failed.".to_string(),
            ));
        }
        return Ok(());
    }

    // Self-attestation: `alg` must match the credential public key's COSE algorithm.
    let expected_alg = match cose_key {
        CosePublicKey::Es256 { .. } => -7,
        CosePublicKey::Rs256 { .. } => -257,
        CosePublicKey::Ed25519 { .. } => -8,
    };
    if alg != expected_alg {
        return Err(AuthError::BadData(
            "WebAuthn 'packed' self-attestation algorithm does not match credential key."
                .to_string(),
        ));
    }
    verify_cose_signature(cose_key, &signed_data, sig).map_err(|_| {
        AuthError::BadData(
            "WebAuthn 'packed' self-attestation signature verification failed.".to_string(),
        )
    })
}

fn verify_fido_u2f_attestation(
    att_stmt: &[(CborItem, CborItem)],
    rp_id_hash: &[u8; 32],
    client_data_hash: &[u8],
    cred_id: &[u8],
    cose_key: &CosePublicKey,
) -> Result<(), AuthError> {
    let CosePublicKey::Es256 { uncompressed_point } = cose_key else {
        return Err(AuthError::BadData(
            "WebAuthn 'fido-u2f' attestation requires an ES256 credential key.".to_string(),
        ));
    };
    if uncompressed_point.len() != 65 || uncompressed_point[0] != 0x04 {
        return Err(AuthError::BadData(
            "WebAuthn 'fido-u2f' credential public key must be an uncompressed P-256 point."
                .to_string(),
        ));
    }
    let sig = match cbor_map_get(att_stmt, "sig") {
        Some(CborItem::Bytes(b)) if !b.is_empty() => b.as_slice(),
        _ => {
            return Err(AuthError::BadData(
                "Invalid 'fido-u2f' attestation: missing 'sig' bytes.".to_string(),
            ));
        }
    };
    let leaf_der = match cbor_map_get(att_stmt, "x5c") {
        Some(CborItem::Array(certs)) if certs.len() == 1 => match &certs[0] {
            CborItem::Bytes(der) if !der.is_empty() => der.as_slice(),
            _ => {
                return Err(AuthError::BadData(
                    "Invalid 'fido-u2f' attestation: malformed certificate in 'x5c'.".to_string(),
                ));
            }
        },
        _ => {
            return Err(AuthError::BadData(
                "Invalid 'fido-u2f' attestation: 'x5c' must contain exactly one certificate."
                    .to_string(),
            ));
        }
    };
    let CertPublicKey::EcdsaP256 { point } = extract_public_key_from_der_cert(leaf_der)? else {
        return Err(AuthError::BadData(
            "WebAuthn 'fido-u2f' attestation certificate must use ECDSA P-256.".to_string(),
        ));
    };
    let mut signed_data =
        Vec::with_capacity(1 + rp_id_hash.len() + client_data_hash.len() + cred_id.len() + 65);
    signed_data.push(0x00);
    signed_data.extend_from_slice(rp_id_hash);
    signed_data.extend_from_slice(client_data_hash);
    signed_data.extend_from_slice(cred_id);
    signed_data.extend_from_slice(uncompressed_point);

    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &point)
        .verify(&signed_data, sig)
        .map_err(|_| {
            AuthError::BadData(
                "WebAuthn 'fido-u2f' attestation signature verification failed.".to_string(),
            )
        })
}

/// Generates 2FA security-key authentication options (`userVerification = "preferred"`).
pub async fn generate_security_key_authentication_options(
    store: &dyn ChallengeStore,
    rp: &RelyingPartyConfig,
    user_id: &str,
    credentials: &[StoredWebAuthnCredential],
) -> Result<(Value, String), AuthError> {
    if credentials.is_empty() {
        return Err(AuthError::BadData(
            "No security key is available for this account. Choose another way to sign in."
                .to_string(),
        ));
    }
    let challenge = generate_webauthn_challenge();
    store
        .set(
            &challenge_keys::security_key_login(user_id),
            challenge.clone(),
            WEBAUTHN_CHALLENGE_TTL,
        )
        .await?;

    let allow_credentials: Vec<Value> = credentials
        .iter()
        .map(|c| {
            let mut obj = json!({
                "id": c.credential_id,
                "type": "public-key",
            });
            if !c.transports.is_empty() {
                obj["transports"] = json!(c.transports);
            }
            obj
        })
        .collect();

    let options = json!({
        "challenge": challenge,
        "rpId": rp.rp_id,
        "timeout": 300_000,
        "allowCredentials": allow_credentials,
        "userVerification": UserVerificationPolicy::Preferred.as_str(),
    });
    Ok((options, challenge))
}

/// Generates discoverable passkey authentication options (`userVerification = "required"`)
/// and returns `(options, challenge_id)`.
pub async fn generate_passkey_authentication_options(
    store: &dyn ChallengeStore,
    rp: &RelyingPartyConfig,
) -> Result<(Value, String), AuthError> {
    let challenge = generate_webauthn_challenge();
    let challenge_id = generate_webauthn_challenge();
    store
        .set(
            &challenge_keys::passkey_login(&challenge_id),
            challenge.clone(),
            WEBAUTHN_CHALLENGE_TTL,
        )
        .await?;
    let options = json!({
        "challenge": challenge,
        "rpId": rp.rp_id,
        "timeout": 300_000,
        "userVerification": UserVerificationPolicy::Required.as_str(),
    });
    Ok((options, challenge_id))
}

/// Verifies a WebAuthn authentication assertion (`clientDataJSON`, `authenticatorData` UP/UV/rpIdHash,
/// `signCount` anti-cloning, optional discoverable `userHandle == base64url(userId)`, and cryptographic signature).
///
/// Returns the updated `signCount` on success.
pub fn verify_authentication_assertion(
    rp: &RelyingPartyConfig,
    expected_challenge: &str,
    policy: UserVerificationPolicy,
    credential: &StoredWebAuthnCredential,
    assertion: &AuthenticationAssertionPayload,
    require_user_handle_match: bool,
) -> Result<u32, AuthError> {
    if assertion.id != credential.credential_id {
        return Err(AuthError::BadData(
            "Credential ID mismatch during WebAuthn verification.".to_string(),
        ));
    }

    if require_user_handle_match {
        let expected_handle = URL_SAFE_NO_PAD.encode(credential.user_id.as_bytes());
        let presented = assertion
            .user_handle_b64
            .as_deref()
            .ok_or_else(|| AuthError::BadData(PASSKEY_LOGIN_ERROR.to_string()))?;
        if !bool::from(presented.as_bytes().ct_eq(expected_handle.as_bytes())) {
            return Err(AuthError::BadData(PASSKEY_LOGIN_ERROR.to_string()));
        }
    }

    let client_data_bytes = URL_SAFE_NO_PAD
        .decode(&assertion.client_data_json_b64)
        .map_err(|_| AuthError::BadData("Invalid clientDataJSON encoding.".to_string()))?;
    verify_client_data_json(
        &client_data_bytes,
        "webauthn.get",
        expected_challenge,
        &rp.origin,
    )?;

    let auth_data_bytes = URL_SAFE_NO_PAD
        .decode(&assertion.authenticator_data_b64)
        .map_err(|_| AuthError::BadData("Invalid authenticatorData encoding.".to_string()))?;
    let auth_data = parse_authenticator_data(&auth_data_bytes)?;
    verify_auth_data_flags(&auth_data, &rp.rp_id, policy.requires_uv())?;

    // Monotonic signCount check (WebAuthn Level 2 §7.2 step 21).
    if (auth_data.sign_count > 0 || credential.counter > 0)
        && auth_data.sign_count <= credential.counter
    {
        return Err(AuthError::BadData(
            "Authenticator signature counter did not advance (possible cloned authenticator)."
                .to_string(),
        ));
    }

    let cose_bytes = URL_SAFE_NO_PAD
        .decode(&credential.public_key_cose_b64)
        .map_err(|_| AuthError::BadData("Invalid stored credential public key.".to_string()))?;
    let cose_key = parse_cose_public_key(&cose_bytes)?;
    let signature_bytes = URL_SAFE_NO_PAD
        .decode(&assertion.signature_b64)
        .map_err(|_| AuthError::BadData("Invalid assertion signature encoding.".to_string()))?;

    let client_data_hash = Sha256::digest(&client_data_bytes);
    let mut signed_data = Vec::with_capacity(auth_data_bytes.len() + 32);
    signed_data.extend_from_slice(&auth_data_bytes);
    signed_data.extend_from_slice(&client_data_hash);

    verify_cose_signature(&cose_key, &signed_data, &signature_bytes)?;
    Ok(auth_data.sign_count)
}

/// Parses and validates `clientDataJSON` against expected `type`, `challenge`, and `origin`.
///
/// `crossOrigin` is read and not judged, as `@simplewebauthn/server` (what
/// Node verifies with) leaves it: a prompt raised in another site's frame
/// still has to name this origin and answer this challenge.
pub fn verify_client_data_json(
    raw_bytes: &[u8],
    expected_type: &str,
    expected_challenge: &str,
    expected_origin: &str,
) -> Result<ClientDataJson, AuthError> {
    let parsed: ClientDataJson = serde_json::from_slice(raw_bytes)
        .map_err(|_| AuthError::BadData("Invalid clientDataJSON payload.".to_string()))?;
    if parsed.kind != expected_type {
        return Err(AuthError::BadData(format!(
            "Unexpected WebAuthn ceremony type '{}', expected '{expected_type}'.",
            parsed.kind
        )));
    }
    if !bool::from(
        parsed
            .challenge
            .as_bytes()
            .ct_eq(expected_challenge.as_bytes()),
    ) {
        return Err(AuthError::BadData(
            "WebAuthn challenge mismatch.".to_string(),
        ));
    }
    if parsed.origin != expected_origin {
        return Err(AuthError::BadData(format!(
            "WebAuthn origin '{}' does not match expected origin '{expected_origin}'.",
            parsed.origin
        )));
    }
    Ok(parsed)
}

/// Parses raw WebAuthn `authenticatorData` bytes (including attested credential data when `AT` is set).
pub fn parse_authenticator_data(bytes: &[u8]) -> Result<ParsedAuthenticatorData, AuthError> {
    if bytes.len() < 37 {
        return Err(AuthError::BadData(
            "authenticatorData is shorter than 37 bytes.".to_string(),
        ));
    }
    let mut rp_id_hash = [0u8; 32];
    rp_id_hash.copy_from_slice(&bytes[..32]);
    let flags = bytes[32];
    let user_present = (flags & 0x01) != 0;
    let user_verified = (flags & 0x04) != 0;
    let has_attested_credential_data = (flags & 0x40) != 0;
    let sign_count = u32::from_be_bytes([bytes[33], bytes[34], bytes[35], bytes[36]]);

    let mut credential_id = None;
    let mut credential_public_key_cose = None;

    if has_attested_credential_data {
        // 16-byte AAGUID + 2-byte credIdLen
        if bytes.len() < 37 + 18 {
            return Err(AuthError::BadData(
                "Truncated attested credential data in authenticatorData.".to_string(),
            ));
        }
        let cred_len = usize::from(u16::from_be_bytes([bytes[53], bytes[54]]));
        let cred_end = 55 + cred_len;
        if cred_len == 0 || bytes.len() <= cred_end {
            return Err(AuthError::BadData(
                "Invalid credential ID length in authenticatorData.".to_string(),
            ));
        }
        credential_id = Some(bytes[55..cred_end].to_vec());
        credential_public_key_cose = Some(bytes[cred_end..].to_vec());
    }

    Ok(ParsedAuthenticatorData {
        rp_id_hash,
        flags,
        user_present,
        user_verified,
        has_attested_credential_data,
        sign_count,
        credential_id,
        credential_public_key_cose,
    })
}

fn verify_auth_data_flags(
    auth_data: &ParsedAuthenticatorData,
    expected_rp_id: &str,
    require_uv: bool,
) -> Result<(), AuthError> {
    let expected_hash = Sha256::digest(expected_rp_id.as_bytes());
    if !bool::from(auth_data.rp_id_hash.ct_eq(&expected_hash)) {
        return Err(AuthError::BadData(
            "WebAuthn RP ID hash mismatch.".to_string(),
        ));
    }
    if !auth_data.user_present {
        return Err(AuthError::BadData(
            "Authenticator did not assert User Present (UP).".to_string(),
        ));
    }
    if require_uv && !auth_data.user_verified {
        return Err(AuthError::BadData(
            "User verification was required, but user could not be verified.".to_string(),
        ));
    }
    Ok(())
}

/// Verifies a WebAuthn signature against a parsed COSE public key using `aws-lc-rs`.
pub fn verify_cose_signature(
    key: &CosePublicKey,
    signed_data: &[u8],
    signature: &[u8],
) -> Result<(), AuthError> {
    let ok = match key {
        CosePublicKey::Es256 { uncompressed_point } => {
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, uncompressed_point)
                .verify(signed_data, signature)
                .is_ok()
        }
        CosePublicKey::Rs256 { pkcs1_der } => {
            UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, pkcs1_der)
                .verify(signed_data, signature)
                .is_ok()
        }
        CosePublicKey::Ed25519 { public_key } => UnparsedPublicKey::new(&ED25519, public_key)
            .verify(signed_data, signature)
            .is_ok(),
    };
    if ok {
        Ok(())
    } else {
        Err(AuthError::BadData(
            "WebAuthn assertion signature verification failed.".to_string(),
        ))
    }
}

/// Minimal pure-Rust CBOR decoder for COSE_Key maps (RFC 8152 / RFC 8949)
/// and attestation objects.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CborItem {
    Int(i64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<CborItem>),
    Map(Vec<(CborItem, CborItem)>),
}

/// How deep a CBOR item may nest. A COSE key is a map of numbers and byte
/// strings; an attestation object a map holding a statement map holding a
/// list of certificates. Anything deeper is no WebAuthn item, and is refused
/// rather than followed down: a request could otherwise nest a map in a map
/// until the decoder ran out of stack.
const MAX_CBOR_DEPTH: usize = 8;

/// The most entries one CBOR map or list may hold.
const MAX_CBOR_ENTRIES: usize = 64;

/// Parses a CBOR-encoded COSE public key (ES256, RS256, or Ed25519).
pub fn parse_cose_public_key(bytes: &[u8]) -> Result<CosePublicKey, AuthError> {
    let mut pos = 0;
    let item = decode_cbor(bytes, &mut pos)?;
    let CborItem::Map(entries) = item else {
        return Err(AuthError::BadData(
            "COSE public key must be a CBOR map.".to_string(),
        ));
    };

    let get_int = |label: i64| -> Option<i64> {
        entries.iter().find_map(|(k, v)| match (k, v) {
            (CborItem::Int(kl), CborItem::Int(val)) if *kl == label => Some(*val),
            _ => None,
        })
    };
    let get_bytes = |label: i64| -> Option<&[u8]> {
        entries.iter().find_map(|(k, v)| match (k, v) {
            (CborItem::Int(kl), CborItem::Bytes(b)) if *kl == label => Some(b.as_slice()),
            _ => None,
        })
    };

    let kty = get_int(1).ok_or_else(|| AuthError::BadData("COSE key missing kty.".to_string()))?;
    let alg = get_int(3).ok_or_else(|| AuthError::BadData("COSE key missing alg.".to_string()))?;

    match (kty, alg) {
        // EC2 + ES256 (P-256)
        (2, -7) => {
            if get_int(-1) != Some(1) {
                return Err(AuthError::BadData(
                    "Unsupported EC curve in COSE key (expected P-256).".to_string(),
                ));
            }
            let x = get_bytes(-2)
                .ok_or_else(|| AuthError::BadData("COSE EC2 key missing x.".to_string()))?;
            let y = get_bytes(-3)
                .ok_or_else(|| AuthError::BadData("COSE EC2 key missing y.".to_string()))?;
            if x.len() != 32 || y.len() != 32 {
                return Err(AuthError::BadData(
                    "Invalid P-256 coordinate length in COSE key.".to_string(),
                ));
            }
            let mut pt = Vec::with_capacity(65);
            pt.push(0x04);
            pt.extend_from_slice(x);
            pt.extend_from_slice(y);
            Ok(CosePublicKey::Es256 {
                uncompressed_point: pt,
            })
        }
        // RSA + RS256
        (3, -257) => {
            let n = get_bytes(-1)
                .ok_or_else(|| AuthError::BadData("COSE RSA key missing n.".to_string()))?;
            let e = get_bytes(-2)
                .ok_or_else(|| AuthError::BadData("COSE RSA key missing e.".to_string()))?;
            Ok(CosePublicKey::Rs256 {
                pkcs1_der: encode_rsa_pkcs1_public_key_der(n, e),
            })
        }
        // OKP + EdDSA (Ed25519)
        (1, -8) => {
            if get_int(-1) != Some(6) {
                return Err(AuthError::BadData(
                    "Unsupported OKP curve in COSE key (expected Ed25519).".to_string(),
                ));
            }
            let x = get_bytes(-2)
                .ok_or_else(|| AuthError::BadData("COSE OKP key missing x.".to_string()))?;
            if x.len() != 32 {
                return Err(AuthError::BadData(
                    "Invalid Ed25519 key length in COSE key.".to_string(),
                ));
            }
            Ok(CosePublicKey::Ed25519 {
                public_key: x.to_vec(),
            })
        }
        _ => Err(AuthError::BadData(format!(
            "Unsupported COSE key type/algorithm (kty={kty}, alg={alg})."
        ))),
    }
}

/// Encodes raw RSA modulus `n` and exponent `e` (big-endian unsigned bytes) into DER `RSAPublicKey`.
pub fn encode_rsa_pkcs1_public_key_der(n: &[u8], e: &[u8]) -> Vec<u8> {
    let n_tlv = der_integer(n);
    let e_tlv = der_integer(e);
    let mut seq_body = Vec::with_capacity(n_tlv.len() + e_tlv.len());
    seq_body.extend_from_slice(&n_tlv);
    seq_body.extend_from_slice(&e_tlv);
    der_sequence(&seq_body)
}

fn der_integer(unsigned_be: &[u8]) -> Vec<u8> {
    let stripped = unsigned_be
        .iter()
        .position(|&b| b != 0)
        .map(|i| &unsigned_be[i..])
        .unwrap_or(&[0u8]);
    let needs_pad = (stripped[0] & 0x80) != 0;
    let content_len = stripped.len() + usize::from(needs_pad);
    let mut out = Vec::with_capacity(2 + content_len);
    out.push(0x02);
    push_der_len(&mut out, content_len);
    if needs_pad {
        out.push(0x00);
    }
    out.extend_from_slice(stripped);
    out
}

fn der_sequence(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + body.len());
    out.push(0x30);
    push_der_len(&mut out, body.len());
    out.extend_from_slice(body);
    out
}

fn push_der_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else {
        out.push(0x82);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
    }
}

fn decode_cbor(bytes: &[u8], pos: &mut usize) -> Result<CborItem, AuthError> {
    decode_cbor_at(bytes, pos, 0)
}

/// [`decode_cbor`] of an item `depth` items down.
fn decode_cbor_at(bytes: &[u8], pos: &mut usize, depth: usize) -> Result<CborItem, AuthError> {
    if depth > MAX_CBOR_DEPTH {
        return Err(AuthError::BadData("CBOR nests too deeply.".to_string()));
    }
    if *pos >= bytes.len() {
        return Err(AuthError::BadData("Unexpected EOF in CBOR.".to_string()));
    }
    let initial = bytes[*pos];
    *pos += 1;
    let major = initial >> 5;
    let ai = initial & 0x1f;
    let arg = decode_cbor_uint(bytes, pos, ai)?;
    // A length past what usize holds is past what any input holds.
    let len = usize::try_from(arg).unwrap_or(usize::MAX);

    match major {
        // A four-byte argument always fits an i64.
        0 => Ok(CborItem::Int(i64::from(arg))),
        1 => Ok(CborItem::Int(-1 - i64::from(arg))),
        2 => Ok(CborItem::Bytes(take_cbor_bytes(bytes, pos, len)?)),
        3 => String::from_utf8(take_cbor_bytes(bytes, pos, len)?)
            .map(CborItem::Text)
            .map_err(|_| AuthError::BadData("CBOR text is not UTF-8.".to_string())),
        4 => {
            let count = cbor_entry_count(len)?;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(decode_cbor_at(bytes, pos, depth + 1)?);
            }
            Ok(CborItem::Array(items))
        }
        5 => {
            let count = cbor_entry_count(len)?;
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                let k = decode_cbor_at(bytes, pos, depth + 1)?;
                let v = decode_cbor_at(bytes, pos, depth + 1)?;
                entries.push((k, v));
            }
            Ok(CborItem::Map(entries))
        }
        _ => Err(AuthError::BadData(format!(
            "Unsupported CBOR major type {major}."
        ))),
    }
}

/// The `len` bytes at `pos`, when the input holds that many.
fn take_cbor_bytes(bytes: &[u8], pos: &mut usize, len: usize) -> Result<Vec<u8>, AuthError> {
    if bytes.len().saturating_sub(*pos) < len {
        return Err(AuthError::BadData(
            "Truncated CBOR byte string.".to_string(),
        ));
    }
    let slice = bytes[*pos..*pos + len].to_vec();
    *pos += len;
    Ok(slice)
}

/// A map's or a list's `count` of entries, when it is no more than
/// [`MAX_CBOR_ENTRIES`].
fn cbor_entry_count(count: usize) -> Result<usize, AuthError> {
    if count > MAX_CBOR_ENTRIES {
        return Err(AuthError::BadData(
            "CBOR map or list is too large.".to_string(),
        ));
    }
    Ok(count)
}

/// A CBOR argument: at most four bytes wide, as WebAuthn's COSE keys and
/// attestation objects need (an eight-byte one is refused).
fn decode_cbor_uint(bytes: &[u8], pos: &mut usize, ai: u8) -> Result<u32, AuthError> {
    match ai {
        0..=23 => Ok(u32::from(ai)),
        24 => {
            if bytes.len().saturating_sub(*pos) < 1 {
                return Err(AuthError::BadData("Truncated CBOR uint8.".to_string()));
            }
            let v = u32::from(bytes[*pos]);
            *pos += 1;
            Ok(v)
        }
        25 => {
            if bytes.len().saturating_sub(*pos) < 2 {
                return Err(AuthError::BadData("Truncated CBOR uint16.".to_string()));
            }
            let v = u32::from(u16::from_be_bytes([bytes[*pos], bytes[*pos + 1]]));
            *pos += 2;
            Ok(v)
        }
        26 => {
            if bytes.len().saturating_sub(*pos) < 4 {
                return Err(AuthError::BadData("Truncated CBOR uint32.".to_string()));
            }
            let v = u32::from_be_bytes([
                bytes[*pos],
                bytes[*pos + 1],
                bytes[*pos + 2],
                bytes[*pos + 3],
            ]);
            *pos += 4;
            Ok(v)
        }
        _ => Err(AuthError::BadData(format!(
            "Unsupported CBOR additional info {ai}."
        ))),
    }
}

// ============================================================================
// 4. Mobile Passkey PKCE S256 Hand-Off (`MobilePasskeyLoginService`)
// ============================================================================

/// Incoming mobile passkey PKCE start parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobilePasskeyRequest {
    /// 43-char base64url SHA-256 PKCE code challenge.
    pub code_challenge: String,
    /// Must be `"S256"`.
    pub code_challenge_method: String,
    /// 43..=128-char RFC 7636 state string.
    pub state: String,
}

/// Validated mobile passkey context bound to this HTTPS server's origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobilePasskeyContext {
    /// 43-char base64url S256 challenge.
    pub code_challenge: String,
    /// `"S256"`.
    pub code_challenge_method: String,
    /// App state string.
    pub state: String,
    /// HTTPS server origin.
    pub server_origin: String,
}

/// Request body for `POST /mobile-passkey-exchange`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobilePasskeyExchangeRequest {
    /// 43-char base64url one-time authorization code.
    pub code: String,
    /// 43..=128-char PKCE code verifier.
    pub code_verifier: String,
    /// Original app state string.
    pub state: String,
}

/// The one-time code and the PKCE code verifier are credentials: neither is printed.
impl std::fmt::Debug for MobilePasskeyExchangeRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobilePasskeyExchangeRequest")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Validates a 43-char base64url random/S256 token (32 bytes encoded without padding).
pub fn is_valid_b64url_32(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Validates an RFC 7636 PKCE verifier / state value (`[A-Za-z0-9._~-]{43,128}`).
pub fn is_valid_pkce_value(value: &str) -> bool {
    (43..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-'))
}

/// Mobile Passkey PKCE `S256` flow (`mobile-passkey-challenge-*` 300s -> `mobile-passkey-code-*` 120s).
#[derive(Debug, Clone, Copy)]
pub struct MobilePasskeyLogin;

impl MobilePasskeyLogin {
    /// Validates a mobile passkey PKCE request and binds it to the HTTPS server origin.
    pub fn validate_request(
        req: &MobilePasskeyRequest,
        rp: &RelyingPartyConfig,
    ) -> Result<MobilePasskeyContext, AuthError> {
        if rp.protocol != HttpProtocol::Https {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        if !is_valid_b64url_32(&req.code_challenge)
            || req.code_challenge_method != "S256"
            || !is_valid_pkce_value(&req.state)
        {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        Ok(MobilePasskeyContext {
            code_challenge: req.code_challenge.clone(),
            code_challenge_method: "S256".to_string(),
            state: req.state.clone(),
            server_origin: rp.origin.clone(),
        })
    }

    /// Stores the mobile challenge context for 300s under `mobile-passkey-challenge-<s256(id)>`.
    pub async fn store_challenge_context(
        store: &dyn ChallengeStore,
        challenge_id: &str,
        context: &MobilePasskeyContext,
    ) -> Result<(), AuthError> {
        let key = challenge_keys::mobile_passkey_challenge(challenge_id);
        // A struct of strings always serializes.
        let serialized = serde_json::to_string(context).unwrap_or_default();
        let ok = store
            .set_nx(&key, serialized, MOBILE_PASSKEY_CHALLENGE_TTL)
            .await?;
        if !ok {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        Ok(())
    }

    /// Atomically consumes and validates the stored mobile challenge context.
    pub async fn consume_challenge_context(
        store: &dyn ChallengeStore,
        challenge_id: &str,
        rp: &RelyingPartyConfig,
    ) -> Result<Option<MobilePasskeyContext>, AuthError> {
        let key = challenge_keys::mobile_passkey_challenge(challenge_id);
        let Some(raw) = store.take(&key).await? else {
            return Ok(None);
        };
        let stored: MobilePasskeyContext = serde_json::from_str(&raw)
            .map_err(|_| AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()))?;
        let validated = Self::validate_request(
            &MobilePasskeyRequest {
                code_challenge: stored.code_challenge.clone(),
                code_challenge_method: stored.code_challenge_method.clone(),
                state: stored.state.clone(),
            },
            rp,
        )?;
        if stored.server_origin != validated.server_origin {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        Ok(Some(validated))
    }

    /// Creates a 120s one-time authorization code (`mobile-passkey-code-<s256(code)>`) and
    /// returns the fixed deep link `oneuptime://passkey?code=...&state=...&serverOrigin=...`.
    pub async fn create_authorization_code(
        store: &dyn ChallengeStore,
        user_id: &str,
        context: &MobilePasskeyContext,
        rp: &RelyingPartyConfig,
    ) -> Result<(String, String), AuthError> {
        if rp.protocol != HttpProtocol::Https || context.server_origin != rp.origin {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        let code = generate_webauthn_challenge();
        let key = challenge_keys::mobile_passkey_code(&code);
        let stored = json!({
            "codeChallenge": context.code_challenge,
            "codeChallengeMethod": "S256",
            "state": context.state,
            "serverOrigin": context.server_origin,
            "userId": user_id,
        });
        let ok = store
            .set_nx(&key, stored.to_string(), MOBILE_PASSKEY_CODE_TTL)
            .await?;
        if !ok {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("code", &code)
            .append_pair("state", &context.state)
            .append_pair("serverOrigin", &context.server_origin)
            .finish();
        let callback = format!("{MOBILE_PASSKEY_CALLBACK_URL}?{query}");
        Ok((code, callback))
    }

    /// Exchanges the one-time authorization code with PKCE `codeVerifier` and `state`.
    /// A wrong verifier leaves the code intact for the legitimate mobile app.
    pub async fn exchange_authorization_code(
        store: &dyn ChallengeStore,
        req: &MobilePasskeyExchangeRequest,
        rp: &RelyingPartyConfig,
    ) -> Result<String, AuthError> {
        if rp.protocol != HttpProtocol::Https
            || !is_valid_b64url_32(&req.code)
            || !is_valid_pkce_value(&req.code_verifier)
            || !is_valid_pkce_value(&req.state)
        {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        let key = challenge_keys::mobile_passkey_code(&req.code);
        let challenge = challenge_keys::sha256_b64url(&req.code_verifier);
        let raw = store
            .take_if_json_matches(
                &key,
                &[
                    ("codeChallenge", &challenge),
                    ("codeChallengeMethod", "S256"),
                    ("state", &req.state),
                    ("serverOrigin", &rp.origin),
                ],
            )
            .await?
            .ok_or_else(|| AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()))?;
        // Taken only as JSON whose fields matched.
        let parsed: Value = serde_json::from_str(&raw).unwrap_or_default();
        let user_id = parsed["userId"]
            .as_str()
            .ok_or_else(|| AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()))?;
        if Uuid::parse_str(user_id).is_err() {
            return Err(AuthError::BadData(MOBILE_PASSKEY_HANDOFF_ERROR.to_string()));
        }
        Ok(user_id.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::signature::{
        EcdsaKeyPair, Ed25519KeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING,
    };
    use ou_cache::LocalCacheBackend;

    /// Helper: encodes a CBOR COSE_Key map for testing.
    fn encode_cbor_uint(major: u8, val: u64, out: &mut Vec<u8>) {
        if val <= 23 {
            out.push((major << 5) | (val as u8));
        } else if val <= 0xff {
            out.push((major << 5) | 24);
            out.push(val as u8);
        } else {
            out.push((major << 5) | 25);
            out.extend_from_slice(&(val as u16).to_be_bytes());
        }
    }

    fn encode_cbor_int(val: i64, out: &mut Vec<u8>) {
        if val >= 0 {
            encode_cbor_uint(0, val as u64, out);
        } else {
            encode_cbor_uint(1, (-1 - val) as u64, out);
        }
    }

    fn encode_cbor_bytes(b: &[u8], out: &mut Vec<u8>) {
        encode_cbor_uint(2, b.len() as u64, out);
        out.extend_from_slice(b);
    }

    fn encode_es256_cose_key(uncompressed: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        encode_cbor_uint(5, 5, &mut out);
        encode_cbor_int(1, &mut out);
        encode_cbor_int(2, &mut out);
        encode_cbor_int(3, &mut out);
        encode_cbor_int(-7, &mut out);
        encode_cbor_int(-1, &mut out);
        encode_cbor_int(1, &mut out);
        encode_cbor_int(-2, &mut out);
        encode_cbor_bytes(&uncompressed[1..33], &mut out);
        encode_cbor_int(-3, &mut out);
        encode_cbor_bytes(&uncompressed[33..65], &mut out);
        out
    }

    fn encode_ed25519_cose_key(pub_bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        encode_cbor_uint(5, 4, &mut out);
        encode_cbor_int(1, &mut out);
        encode_cbor_int(1, &mut out);
        encode_cbor_int(3, &mut out);
        encode_cbor_int(-8, &mut out);
        encode_cbor_int(-1, &mut out);
        encode_cbor_int(6, &mut out);
        encode_cbor_int(-2, &mut out);
        encode_cbor_bytes(pub_bytes, &mut out);
        out
    }

    fn encode_cbor_text(text: &str, out: &mut Vec<u8>) {
        encode_cbor_uint(3, text.len() as u64, out);
        out.extend_from_slice(text.as_bytes());
    }

    /// A CBOR attestation object: `fmt`, the CBOR `statement`, and
    /// `auth_data`.
    fn attestation_object(fmt: &str, statement: &[u8], auth_data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        encode_cbor_uint(5, 3, &mut out);
        encode_cbor_text("fmt", &mut out);
        encode_cbor_text(fmt, &mut out);
        encode_cbor_text("attStmt", &mut out);
        out.extend_from_slice(statement);
        encode_cbor_text("authData", &mut out);
        encode_cbor_bytes(auth_data, &mut out);
        out
    }

    /// `WebAuthn.register`'s answer around `client_data` and
    /// `attestation_object`.
    fn browser_registration(client_data: &Value, attestation_object: &[u8]) -> Value {
        json!({
            "id": "a2V5",
            "rawId": "a2V5",
            "type": "public-key",
            "clientExtensionResults": {},
            "response": {
                "clientDataJSON": URL_SAFE_NO_PAD.encode(client_data.to_string()),
                "attestationObject": URL_SAFE_NO_PAD.encode(attestation_object),
                "transports": ["usb", 7, "nfc"],
            },
        })
    }

    /// `credential` with the value at `pointer` replaced by `value`.
    fn with(credential: &Value, pointer: &str, value: Value) -> Value {
        let mut changed = credential.clone();
        let mut nowhere = Value::Null;
        *changed.pointer_mut(pointer).unwrap_or(&mut nowhere) = value;
        changed
    }

    fn build_auth_data(
        rp_id: &str,
        flags: u8,
        sign_count: u32,
        attested: Option<(&[u8], &[u8])>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&Sha256::digest(rp_id.as_bytes()));
        out.push(flags);
        out.extend_from_slice(&sign_count.to_be_bytes());
        if let Some((cred_id, cose_key)) = attested {
            out.extend_from_slice(&[0u8; 16]); // AAGUID
            out.extend_from_slice(&(cred_id.len() as u16).to_be_bytes());
            out.extend_from_slice(cred_id);
            out.extend_from_slice(cose_key);
        }
        out
    }

    #[test]
    fn relying_party_strips_port_and_brackets_and_checks_origin(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rp = RelyingPartyConfig::from_host(HttpProtocol::Https, "oneuptime.example.com:8443")?;
        assert_eq!(rp.rp_name, "OneUptime");
        assert_eq!(rp.rp_id, "oneuptime.example.com");
        assert_eq!(rp.origin, "https://oneuptime.example.com:8443");

        let v6 = RelyingPartyConfig::from_host(HttpProtocol::Https, "[::1]:8443")?;
        assert_eq!(v6.rp_id, "::1");
        assert_eq!(v6.origin, "https://[::1]:8443");

        assert!(assert_passkey_origin(Some(&rp.origin), &rp.origin).is_ok());
        assert!(assert_passkey_origin(Some("https://evil.com"), &rp.origin).is_err());
        assert!(assert_passkey_origin(None, &rp.origin).is_err());

        let cookie = build_passkey_login_cookie("chal-1", HttpProtocol::Https);
        let hdr = cookie.to_header_value();
        assert!(hdr.starts_with("oneuptime-passkey-login=chal-1;"));
        assert!(hdr.contains("HttpOnly; Secure; SameSite=Strict"));
        Ok(())
    }

    #[tokio::test]
    async fn webauthn_es256_and_ed25519_registration_and_login_end_to_end(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rp = RelyingPartyConfig::from_host(HttpProtocol::Https, "oneuptime.example.com")?;
        let cache = Arc::new(LocalCacheBackend::new(1000));
        let store = CacheChallengeStore::new(cache);
        let _ = format!("{store:?}");

        let user_id = Uuid::new_v4().to_string();
        let rng = SystemRandom::new();
        let alg = &ECDSA_P256_SHA256_ASN1_SIGNING;
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &rng).map_err(|_| "ecdsa gen")?;
        let key_pair = EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref()).map_err(|_| "ecdsa parse")?;
        let cose_key = encode_es256_cose_key(key_pair.public_key().as_ref());
        let cred_id_raw = b"cred-es256-0001";
        let cred_id_b64 = URL_SAFE_NO_PAD.encode(cred_id_raw);

        // 1. Register discoverable passkey
        let (reg_opts, reg_chal) = generate_registration_options(
            &store,
            &rp,
            &user_id,
            "alice@example.com",
            "Alice",
            true,
            &[],
        )
        .await?;
        assert_eq!(reg_opts["rp"]["id"], "oneuptime.example.com");
        assert_eq!(
            reg_opts["authenticatorSelection"]["userVerification"],
            "required"
        );

        let reg_cd = serde_json::to_vec(&json!({
            "type": "webauthn.create",
            "challenge": reg_chal,
            "origin": rp.origin,
        }))?;
        let reg_ad = build_auth_data(
            &rp.rp_id,
            0x01 | 0x04 | 0x40,
            1,
            Some((cred_id_raw, &cose_key)),
        );
        let (got_id, got_cose, got_cnt, is_pk) = verify_registration_response(
            &store,
            &rp,
            &user_id,
            &RegistrationResponsePayload {
                id: cred_id_b64.clone(),
                client_data_json_b64: URL_SAFE_NO_PAD.encode(&reg_cd),
                authenticator_data_b64: URL_SAFE_NO_PAD.encode(&reg_ad),
                attestation_object_b64: None,
                transports: vec!["internal".to_string()],
            },
        )
        .await?;
        assert_eq!(got_id, cred_id_raw);
        assert_eq!(got_cose, cose_key);
        assert_eq!(got_cnt, 1);
        assert!(is_pk);

        // Challenge is single-use (replay fails!)
        assert!(verify_registration_response(
            &store,
            &rp,
            &user_id,
            &RegistrationResponsePayload {
                id: cred_id_b64.clone(),
                client_data_json_b64: URL_SAFE_NO_PAD.encode(&reg_cd),
                authenticator_data_b64: URL_SAFE_NO_PAD.encode(&reg_ad),
                attestation_object_b64: None,
                transports: vec![],
            },
        )
        .await
        .is_err());

        let stored_cred = StoredWebAuthnCredential {
            id: Uuid::new_v4().to_string(),
            user_id: user_id.clone(),
            credential_id: cred_id_b64.clone(),
            public_key_cose_b64: URL_SAFE_NO_PAD.encode(&cose_key),
            counter: 1,
            is_passkey: true,
            name: "MacBook Touch ID".to_string(),
            transports: vec!["internal".to_string()],
        };

        // 2. Discoverable passkey login (requires UV=1 and userHandle == base64url(userId))
        let (pk_opts, chal_id) = generate_passkey_authentication_options(&store, &rp).await?;
        let pk_chal = pk_opts["challenge"]
            .as_str()
            .ok_or("challenge")?
            .to_string();
        let taken_chal = store
            .take(&challenge_keys::passkey_login(&chal_id))
            .await?
            .ok_or("taken")?;
        assert_eq!(taken_chal, pk_chal);

        let auth_cd = serde_json::to_vec(&json!({
            "type": "webauthn.get",
            "challenge": pk_chal,
            "origin": rp.origin,
        }))?;
        let auth_ad = build_auth_data(&rp.rp_id, 0x01 | 0x04, 2, None);
        let mut signed_msg = auth_ad.clone();
        signed_msg.extend_from_slice(&Sha256::digest(&auth_cd));
        let sig = key_pair.sign(&rng, &signed_msg).map_err(|_| "sign")?;

        let assertion = AuthenticationAssertionPayload {
            id: cred_id_b64.clone(),
            client_data_json_b64: URL_SAFE_NO_PAD.encode(&auth_cd),
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_ad),
            signature_b64: URL_SAFE_NO_PAD.encode(sig.as_ref()),
            user_handle_b64: Some(URL_SAFE_NO_PAD.encode(user_id.as_bytes())),
        };
        let new_cnt = verify_authentication_assertion(
            &rp,
            &pk_chal,
            UserVerificationPolicy::Required,
            &stored_cred,
            &assertion,
            true,
        )?;
        assert_eq!(new_cnt, 2);

        // Wrong userHandle fails for discoverable passkey
        let mut wrong_handle = assertion.clone();
        wrong_handle.user_handle_b64 = Some(URL_SAFE_NO_PAD.encode(b"someone-else"));
        assert!(verify_authentication_assertion(
            &rp,
            &pk_chal,
            UserVerificationPolicy::Required,
            &stored_cred,
            &wrong_handle,
            true,
        )
        .is_err());

        // Cloned counter (<= stored counter) fails!
        let mut stale_cred = stored_cred.clone();
        stale_cred.counter = 2;
        assert!(verify_authentication_assertion(
            &rp,
            &pk_chal,
            UserVerificationPolicy::Required,
            &stale_cred,
            &assertion,
            true,
        )
        .is_err());

        // 3. 2FA security key login (preferred UV -> accepts UV=0, e.g. clamshell laptop / plain USB key)
        let (_, sk_chal) = generate_security_key_authentication_options(
            &store,
            &rp,
            &user_id,
            std::slice::from_ref(&stored_cred),
        )
        .await?;
        let sk_cd = serde_json::to_vec(&json!({
            "type": "webauthn.get",
            "challenge": sk_chal,
            "origin": rp.origin,
        }))?;
        let sk_ad = build_auth_data(&rp.rp_id, 0x01, 5, None); // UP=1, UV=0
        let mut sk_msg = sk_ad.clone();
        sk_msg.extend_from_slice(&Sha256::digest(&sk_cd));
        let sk_sig = key_pair.sign(&rng, &sk_msg).map_err(|_| "sign")?;
        let sk_assertion = AuthenticationAssertionPayload {
            id: cred_id_b64,
            client_data_json_b64: URL_SAFE_NO_PAD.encode(&sk_cd),
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(&sk_ad),
            signature_b64: URL_SAFE_NO_PAD.encode(sk_sig.as_ref()),
            user_handle_b64: None,
        };
        assert_eq!(
            verify_authentication_assertion(
                &rp,
                &sk_chal,
                UserVerificationPolicy::Preferred,
                &stored_cred,
                &sk_assertion,
                false,
            )?,
            5
        );
        // Same UV=0 assertion fails when UV is Required!
        assert!(verify_authentication_assertion(
            &rp,
            &sk_chal,
            UserVerificationPolicy::Required,
            &stored_cred,
            &sk_assertion,
            false,
        )
        .is_err());

        // 4. Ed25519 COSE key verification + reauthentication options
        let ed_pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "ed gen")?;
        let ed_kp = Ed25519KeyPair::from_pkcs8(ed_pkcs8.as_ref()).map_err(|_| "ed parse")?;
        let ed_cose = encode_ed25519_cose_key(ed_kp.public_key().as_ref());
        let ed_key = parse_cose_public_key(&ed_cose)?;
        let ed_sig = ed_kp.sign(b"test-payload");
        verify_cose_signature(&ed_key, b"test-payload", ed_sig.as_ref())?;
        assert!(verify_cose_signature(&ed_key, b"tampered", ed_sig.as_ref()).is_err());

        Ok(())
    }

    #[tokio::test]
    async fn mobile_passkey_pkce_handoff_and_failing_store(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rp = RelyingPartyConfig::from_host(HttpProtocol::Https, "oneuptime.example.com")?;
        let http_rp = RelyingPartyConfig::from_host(HttpProtocol::Http, "localhost:3000")?;
        let store = InMemoryChallengeStore::new();

        let verifier = "v".repeat(64);
        let challenge = challenge_keys::sha256_b64url(&verifier);
        let state = "s".repeat(48);

        // Plain HTTP rejected for mobile passkey hand-off
        let req = MobilePasskeyRequest {
            code_challenge: challenge.clone(),
            code_challenge_method: "S256".to_string(),
            state: state.clone(),
        };
        assert!(MobilePasskeyLogin::validate_request(&req, &http_rp).is_err());

        let ctx = MobilePasskeyLogin::validate_request(&req, &rp)?;
        let challenge_id = generate_webauthn_challenge();
        MobilePasskeyLogin::store_challenge_context(&store, &challenge_id, &ctx).await?;
        // Duplicate challenge_id rejected (NX)
        assert!(
            MobilePasskeyLogin::store_challenge_context(&store, &challenge_id, &ctx)
                .await
                .is_err()
        );

        let consumed = MobilePasskeyLogin::consume_challenge_context(&store, &challenge_id, &rp)
            .await?
            .ok_or("expected context")?;
        assert_eq!(consumed, ctx);
        assert!(
            MobilePasskeyLogin::consume_challenge_context(&store, &challenge_id, &rp)
                .await?
                .is_none()
        );

        let user_id = Uuid::new_v4().to_string();
        let (code, deep_link) =
            MobilePasskeyLogin::create_authorization_code(&store, &user_id, &consumed, &rp).await?;
        assert!(deep_link.starts_with("oneuptime://passkey?"));
        assert!(deep_link.contains(&code));

        // Wrong verifier fails AND does NOT burn the code!
        assert!(MobilePasskeyLogin::exchange_authorization_code(
            &store,
            &MobilePasskeyExchangeRequest {
                code: code.clone(),
                code_verifier: "w".repeat(64),
                state: state.clone(),
            },
            &rp,
        )
        .await
        .is_err());

        // Legitimate app still succeeds with the right verifier
        let redeemed_user_id = MobilePasskeyLogin::exchange_authorization_code(
            &store,
            &MobilePasskeyExchangeRequest {
                code: code.clone(),
                code_verifier: verifier.clone(),
                state: state.clone(),
            },
            &rp,
        )
        .await?;
        assert_eq!(redeemed_user_id, user_id);

        // Second redemption fails (one-time use)
        assert!(MobilePasskeyLogin::exchange_authorization_code(
            &store,
            &MobilePasskeyExchangeRequest {
                code,
                code_verifier: verifier,
                state,
            },
            &rp,
        )
        .await
        .is_err());

        // FailingChallengeStore fails closed with 503
        let failing = FailingChallengeStore;
        assert_eq!(
            failing
                .set_nx("k", "v".to_string(), Duration::from_secs(10))
                .await
                .err()
                .map(|e| e.status_code()),
            Some(http::StatusCode::SERVICE_UNAVAILABLE)
        );
        assert!(failing
            .set("k", "v".to_string(), Duration::from_secs(10))
            .await
            .is_err());
        assert!(failing.take("k").await.is_err());
        assert!(failing.take_if_json_matches("k", &[]).await.is_err());
        assert!(failing.get("k").await.is_err());
        assert!(failing.take_if_equals("k", "v").await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn passkeys_rs256_cose_cache_store_expiry_and_error_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use aws_lc_rs::rsa::KeySize;
        use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};

        // CacheChallengeStore set_nx & take_if_json_matches
        let cache_store = CacheChallengeStore::new(Arc::new(LocalCacheBackend::new(100)));
        assert!(
            cache_store
                .set_nx("nx1", r#"{"a":"1"}"#.to_string(), Duration::from_secs(10))
                .await?
        );
        assert!(
            !cache_store
                .set_nx("nx1", r#"{"a":"2"}"#.to_string(), Duration::from_secs(10))
                .await?
        );
        assert!(cache_store
            .take_if_json_matches("nx1", &[("a", "wrong")])
            .await?
            .is_none());
        assert!(cache_store
            .take_if_json_matches("nx1", &[("a", "1")])
            .await?
            .is_some());
        assert!(cache_store
            .take_if_json_matches("missing", &[("a", "1")])
            .await?
            .is_none());

        // CacheChallengeStore get leaves the entry; take_if_equals takes only its own value
        let held = Duration::from_secs(10);
        cache_store.set("fence", "1:ours".to_string(), held).await?;
        assert_eq!(cache_store.get("fence").await?.as_deref(), Some("1:ours"));
        assert_eq!(cache_store.get("fence").await?.as_deref(), Some("1:ours"));
        assert!(!cache_store.take_if_equals("fence", "1:theirs").await?);
        assert!(cache_store.take_if_equals("fence", "1:ours").await?);
        assert_eq!(cache_store.get("fence").await?, None);
        assert!(!cache_store.take_if_equals("fence", "1:ours").await?);

        // InMemoryChallengeStore expiry on take, set_nx, take_if_json_matches
        let mem = InMemoryChallengeStore::new();
        mem.set("exp1", r#"{"k":"v"}"#.to_string(), Duration::from_millis(5))
            .await?;
        mem.set("exp2", r#"{"k":"v"}"#.to_string(), Duration::from_millis(5))
            .await?;
        mem.set("exp3", "not-json".to_string(), Duration::from_secs(10))
            .await?;
        tokio::time::sleep(Duration::from_millis(15)).await;
        assert!(mem.take("exp1").await?.is_none());
        assert!(mem
            .take_if_json_matches("exp2", &[("k", "v")])
            .await?
            .is_none());
        assert!(
            mem.set_nx("exp1", "fresh".to_string(), Duration::from_secs(10))
                .await?
        );
        assert!(mem
            .take_if_json_matches("exp3", &[("k", "v")])
            .await?
            .is_none());

        // InMemoryChallengeStore get leaves the entry; take_if_equals takes only its own,
        // live value
        mem.set("fence", "1:ours".to_string(), Duration::from_secs(10))
            .await?;
        assert_eq!(mem.get("fence").await?.as_deref(), Some("1:ours"));
        assert_eq!(mem.get("fence").await?.as_deref(), Some("1:ours"));
        assert!(!mem.take_if_equals("fence", "1:theirs").await?);
        assert!(mem.take_if_equals("fence", "1:ours").await?);
        assert_eq!(mem.get("fence").await?, None);
        mem.set("gone", "1:ours".to_string(), Duration::from_millis(5))
            .await?;
        tokio::time::sleep(Duration::from_millis(15)).await;
        assert_eq!(mem.get("gone").await?, None);
        assert!(!mem.take_if_equals("gone", "1:ours").await?);

        // RS256 COSE key parsing & signature verification
        let rsa_kp = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa")?;
        let der = rsa_kp.public_key().as_ref();
        // Extract n and e from PKCS#1 DER via simple TLV scan
        // A 2048-bit key's SEQUENCE length is in the long form.
        let mut p = 0;
        assert_eq!(der[p], 0x30);
        p += 1;
        assert!(der[p] >= 0x80);
        let nb = usize::from(der[p] & 0x7f);
        p += 1 + nb;
        let read_int = |buf: &[u8], idx: &mut usize| -> Vec<u8> {
            *idx += 1; // 0x02
            let b = buf[*idx];
            *idx += 1;
            let len = if b < 0x80 {
                usize::from(b)
            } else {
                let nb = usize::from(b & 0x7f);
                let mut l = 0usize;
                for _ in 0..nb {
                    l = (l << 8) | usize::from(buf[*idx]);
                    *idx += 1;
                }
                l
            };
            let v = buf[*idx..*idx + len].to_vec();
            *idx += len;
            if v.first() == Some(&0) && v.len() > 1 {
                v[1..].to_vec()
            } else {
                v
            }
        };
        let n_bytes = read_int(der, &mut p);
        let e_bytes = read_int(der, &mut p);

        let mut rsa_cose = Vec::new();
        encode_cbor_uint(5, 4, &mut rsa_cose);
        encode_cbor_int(1, &mut rsa_cose);
        encode_cbor_int(3, &mut rsa_cose);
        encode_cbor_int(3, &mut rsa_cose);
        encode_cbor_int(-257, &mut rsa_cose);
        encode_cbor_int(-1, &mut rsa_cose);
        encode_cbor_bytes(&n_bytes, &mut rsa_cose);
        encode_cbor_int(-2, &mut rsa_cose);
        encode_cbor_bytes(&e_bytes, &mut rsa_cose);

        let parsed_rsa = parse_cose_public_key(&rsa_cose)?;
        let mut rsa_sig = vec![0u8; rsa_kp.public_modulus_len()];
        let rng = SystemRandom::new();
        let signed = rsa_kp.sign(&RSA_PKCS1_SHA256, &rng, b"webauthn-rsa", &mut rsa_sig);
        signed.map_err(|_| "rsa sign")?;
        verify_cose_signature(&parsed_rsa, b"webauthn-rsa", &rsa_sig)?;

        // Invalid COSE keys & CBOR edge cases
        assert!(parse_cose_public_key(&[]).is_err());
        assert!(parse_cose_public_key(&[0x01]).is_err()); // not map
        assert!(parse_cose_public_key(&[0xa0]).is_err()); // empty map missing kty
        assert!(parse_cose_public_key(&[0xb9, 0x00, 0x64]).is_err()); // map > 64
        assert!(parse_cose_public_key(&[0x58]).is_err()); // truncated uint8
        assert!(parse_cose_public_key(&[0x59, 0x00]).is_err()); // truncated uint16
        assert!(parse_cose_public_key(&[0x5a, 0x00, 0x01]).is_err()); // truncated uint32
        assert!(parse_cose_public_key(&[0x5b]).is_err()); // unsupported ai
        assert!(parse_cose_public_key(&[0x61, b'a']).is_err()); // text major type

        // ClientDataJSON & AuthenticatorData & empty credentials error branches
        let rp = RelyingPartyConfig::from_host(HttpProtocol::Https, "oneuptime.example.com")?;
        assert!(RelyingPartyConfig::from_host(HttpProtocol::Https, "").is_err());
        assert!(
            generate_security_key_authentication_options(&mem, &rp, "u1", &[])
                .await
                .is_err()
        );

        assert!(verify_client_data_json(b"{bad", "webauthn.get", "c", &rp.origin).is_err());
        assert!(verify_client_data_json(
            br#"{"type":"webauthn.create","challenge":"c","origin":"https://oneuptime.example.com"}"#,
            "webauthn.get",
            "c",
            &rp.origin
        )
        .is_err());
        assert!(verify_client_data_json(
            br#"{"type":"webauthn.get","challenge":"wrong","origin":"https://oneuptime.example.com"}"#,
            "webauthn.get",
            "c",
            &rp.origin
        )
        .is_err());
        assert!(verify_client_data_json(
            br#"{"type":"webauthn.get","challenge":"c","origin":"https://evil.com"}"#,
            "webauthn.get",
            "c",
            &rp.origin
        )
        .is_err());
        // Taken from another site's frame too, as simplewebauthn takes it.
        let framed = verify_client_data_json(
            br#"{"type":"webauthn.get","challenge":"c","origin":"https://oneuptime.example.com","crossOrigin":true}"#,
            "webauthn.get",
            "c",
            &rp.origin,
        )?;
        assert_eq!(framed.cross_origin, Some(true));

        assert!(parse_authenticator_data(&[0u8; 10]).is_err());
        assert!(parse_authenticator_data(&build_auth_data(&rp.rp_id, 0x41, 0, None)).is_err()); // AT set but truncated
        let bad_rp_ad = parse_authenticator_data(&build_auth_data("other.com", 0x01, 0, None))?;
        assert!(verify_auth_data_flags(&bad_rp_ad, &rp.rp_id, false).is_err());
        let no_up_ad = parse_authenticator_data(&build_auth_data(&rp.rp_id, 0x00, 0, None))?;
        assert!(verify_auth_data_flags(&no_up_ad, &rp.rp_id, false).is_err());

        // Security-key registration (is_passkey = false) with transports + registration error paths
        let cred_with_transports = StoredWebAuthnCredential {
            id: "rec-1".to_string(),
            name: "YubiKey".to_string(),
            credential_id: "cid".to_string(),
            user_id: "u1".to_string(),
            public_key_cose_b64: "!!!bad!!!".to_string(),
            counter: 0,
            transports: vec!["usb".to_string()],
            is_passkey: false,
        };
        let (reg_opts, _) = generate_registration_options(
            &mem,
            &rp,
            "u-sec",
            "sec@example.com",
            "Sec",
            false,
            std::slice::from_ref(&cred_with_transports),
        )
        .await?;
        assert_eq!(reg_opts["excludeCredentials"][0]["transports"][0], "usb");
        let (sk_opts, _) = generate_security_key_authentication_options(
            &mem,
            &rp,
            "u-sec",
            std::slice::from_ref(&cred_with_transports),
        )
        .await?;
        assert_eq!(sk_opts["allowCredentials"][0]["transports"][0], "usb");

        // Bad stored registration JSON / missing challenge / bad b64 / missing AT / mismatched cred id
        mem.set(
            &challenge_keys::registration("u-bad1"),
            "{bad".to_string(),
            Duration::from_secs(10),
        )
        .await?;
        assert!(verify_registration_response(
            &mem,
            &rp,
            "u-bad1",
            &RegistrationResponsePayload {
                id: "x".to_string(),
                client_data_json_b64: "x".to_string(),
                authenticator_data_b64: "x".to_string(),
                attestation_object_b64: None,
                transports: vec![],
            }
        )
        .await
        .is_err());

        mem.set(
            &challenge_keys::registration("u-bad2"),
            "{}".to_string(),
            Duration::from_secs(10),
        )
        .await?;
        assert!(verify_registration_response(
            &mem,
            &rp,
            "u-bad2",
            &RegistrationResponsePayload {
                id: "x".to_string(),
                client_data_json_b64: "x".to_string(),
                authenticator_data_b64: "x".to_string(),
                attestation_object_b64: None,
                transports: vec![],
            }
        )
        .await
        .is_err());

        let valid_reg_chal =
            json!({"challenge":"c1","requireUserVerification":false,"isPasskey":false}).to_string();
        mem.set(
            &challenge_keys::registration("u-bad3"),
            valid_reg_chal.clone(),
            Duration::from_secs(10),
        )
        .await?;
        assert!(verify_registration_response(
            &mem,
            &rp,
            "u-bad3",
            &RegistrationResponsePayload {
                id: "x".to_string(),
                client_data_json_b64: "!!!".to_string(),
                authenticator_data_b64: "x".to_string(),
                attestation_object_b64: None,
                transports: vec![],
            }
        )
        .await
        .is_err());

        let reg_cd = URL_SAFE_NO_PAD.encode(serde_json::to_vec(
            &json!({"type":"webauthn.create","challenge":"c1","origin":rp.origin}),
        )?);
        mem.set(
            &challenge_keys::registration("u-bad4"),
            valid_reg_chal.clone(),
            Duration::from_secs(10),
        )
        .await?;
        assert!(verify_registration_response(
            &mem,
            &rp,
            "u-bad4",
            &RegistrationResponsePayload {
                id: "x".to_string(),
                client_data_json_b64: reg_cd.clone(),
                authenticator_data_b64: "!!!".to_string(),
                attestation_object_b64: None,
                transports: vec![],
            }
        )
        .await
        .is_err());

        // Valid UP=1 but NO AT flag -> missing attested credential ID
        let no_at = URL_SAFE_NO_PAD.encode(build_auth_data(&rp.rp_id, 0x01, 0, None));
        mem.set(
            &challenge_keys::registration("u-bad5"),
            valid_reg_chal.clone(),
            Duration::from_secs(10),
        )
        .await?;
        assert!(verify_registration_response(
            &mem,
            &rp,
            "u-bad5",
            &RegistrationResponsePayload {
                id: "x".to_string(),
                client_data_json_b64: reg_cd.clone(),
                authenticator_data_b64: no_at,
                attestation_object_b64: None,
                transports: vec![],
            }
        )
        .await
        .is_err());

        // Valid AT + COSE key but payload.id doesn't match attested credential ID
        let ed_pk8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| "ed")?;
        let ed_kp = Ed25519KeyPair::from_pkcs8(ed_pk8.as_ref()).map_err(|_| "ed")?;
        let ed_cose = encode_ed25519_cose_key(ed_kp.public_key().as_ref());
        let with_at = URL_SAFE_NO_PAD.encode(build_auth_data(
            &rp.rp_id,
            0x41,
            0,
            Some((b"real-id", &ed_cose)),
        ));
        mem.set(
            &challenge_keys::registration("u-bad6"),
            valid_reg_chal,
            Duration::from_secs(10),
        )
        .await?;
        assert!(verify_registration_response(
            &mem,
            &rp,
            "u-bad6",
            &RegistrationResponsePayload {
                id: "wrong-id".to_string(),
                client_data_json_b64: reg_cd,
                authenticator_data_b64: with_at,
                attestation_object_b64: None,
                transports: vec![],
            }
        )
        .await
        .is_err());

        // Authentication assertion error branches: id mismatch, missing userHandle, bad b64s, bad stored COSE b64, bad sig b64
        let auth_cd = URL_SAFE_NO_PAD.encode(serde_json::to_vec(
            &json!({"type":"webauthn.get","challenge":"ch","origin":rp.origin}),
        )?);
        let auth_ad = URL_SAFE_NO_PAD.encode(build_auth_data(&rp.rp_id, 0x05, 1, None));
        assert!(verify_authentication_assertion(
            &rp,
            "ch",
            UserVerificationPolicy::Preferred,
            &cred_with_transports,
            &AuthenticationAssertionPayload {
                id: "other".to_string(),
                client_data_json_b64: auth_cd.clone(),
                authenticator_data_b64: auth_ad.clone(),
                signature_b64: "AA".to_string(),
                user_handle_b64: None,
            },
            false
        )
        .is_err());
        assert!(verify_authentication_assertion(
            &rp,
            "ch",
            UserVerificationPolicy::Required,
            &cred_with_transports,
            &AuthenticationAssertionPayload {
                id: "cid".to_string(),
                client_data_json_b64: auth_cd.clone(),
                authenticator_data_b64: auth_ad.clone(),
                signature_b64: "AA".to_string(),
                user_handle_b64: None,
            },
            true
        )
        .is_err());
        assert!(verify_authentication_assertion(
            &rp,
            "ch",
            UserVerificationPolicy::Preferred,
            &cred_with_transports,
            &AuthenticationAssertionPayload {
                id: "cid".to_string(),
                client_data_json_b64: "!!!".to_string(),
                authenticator_data_b64: auth_ad.clone(),
                signature_b64: "AA".to_string(),
                user_handle_b64: None,
            },
            false
        )
        .is_err());
        assert!(verify_authentication_assertion(
            &rp,
            "ch",
            UserVerificationPolicy::Preferred,
            &cred_with_transports,
            &AuthenticationAssertionPayload {
                id: "cid".to_string(),
                client_data_json_b64: auth_cd.clone(),
                authenticator_data_b64: "!!!".to_string(),
                signature_b64: "AA".to_string(),
                user_handle_b64: None,
            },
            false
        )
        .is_err());
        assert!(verify_authentication_assertion(
            &rp,
            "ch",
            UserVerificationPolicy::Preferred,
            &cred_with_transports,
            &AuthenticationAssertionPayload {
                id: "cid".to_string(),
                client_data_json_b64: auth_cd.clone(),
                authenticator_data_b64: auth_ad.clone(),
                signature_b64: "AA".to_string(),
                user_handle_b64: None,
            },
            false
        )
        .is_err());
        let mut cred_valid_cose = cred_with_transports.clone();
        cred_valid_cose.public_key_cose_b64 = URL_SAFE_NO_PAD.encode(&ed_cose);
        assert!(verify_authentication_assertion(
            &rp,
            "ch",
            UserVerificationPolicy::Preferred,
            &cred_valid_cose,
            &AuthenticationAssertionPayload {
                id: "cid".to_string(),
                client_data_json_b64: auth_cd,
                authenticator_data_b64: auth_ad,
                signature_b64: "!!!".to_string(),
                user_handle_b64: None,
            },
            false
        )
        .is_err());

        // parse_authenticator_data: cred_len == 0 with AT set
        let mut zero_cred = build_auth_data(&rp.rp_id, 0x41, 0, None);
        zero_cred.extend_from_slice(&[0u8; 18]);
        assert!(parse_authenticator_data(&zero_cred).is_err());

        // COSE key detailed error branches + CBOR uint32 + truncated bytes
        let encode_map = |pairs: &[(i64, Result<i64, &[u8]>)]| -> Vec<u8> {
            let mut b = Vec::new();
            encode_cbor_uint(5, pairs.len() as u64, &mut b);
            for (k, v) in pairs {
                encode_cbor_int(*k, &mut b);
                match v {
                    Ok(iv) => encode_cbor_int(*iv, &mut b),
                    Err(bv) => encode_cbor_bytes(bv, &mut b),
                }
            }
            b
        };
        assert!(
            parse_cose_public_key(&encode_map(&[(1, Ok(2)), (3, Ok(-7)), (-1, Ok(2))])).is_err()
        ); // wrong EC curve
        assert!(
            parse_cose_public_key(&encode_map(&[(1, Ok(2)), (3, Ok(-7)), (-1, Ok(1))])).is_err()
        ); // missing x
        assert!(parse_cose_public_key(&encode_map(&[
            (1, Ok(2)),
            (3, Ok(-7)),
            (-1, Ok(1)),
            (-2, Err(&[0u8; 32]))
        ]))
        .is_err()); // missing y
        assert!(parse_cose_public_key(&encode_map(&[
            (1, Ok(2)),
            (3, Ok(-7)),
            (-1, Ok(1)),
            (-2, Err(&[0u8; 16])),
            (-3, Err(&[0u8; 32]))
        ]))
        .is_err()); // bad coord len
        assert!(parse_cose_public_key(&encode_map(&[(1, Ok(3)), (3, Ok(-257))])).is_err()); // RSA missing n
        assert!(parse_cose_public_key(&encode_map(&[
            (1, Ok(3)),
            (3, Ok(-257)),
            (-1, Err(&[1, 2]))
        ]))
        .is_err()); // RSA missing e
        assert!(
            parse_cose_public_key(&encode_map(&[(1, Ok(1)), (3, Ok(-8)), (-1, Ok(7))])).is_err()
        ); // OKP bad curve
        assert!(
            parse_cose_public_key(&encode_map(&[(1, Ok(1)), (3, Ok(-8)), (-1, Ok(6))])).is_err()
        ); // OKP missing x
        assert!(parse_cose_public_key(&encode_map(&[
            (1, Ok(1)),
            (3, Ok(-8)),
            (-1, Ok(6)),
            (-2, Err(&[0u8; 16]))
        ]))
        .is_err()); // OKP bad len
        assert!(parse_cose_public_key(&encode_map(&[(1, Ok(99)), (3, Ok(-99))])).is_err()); // unsupported kty/alg
        assert!(parse_cose_public_key(&[0x5a, 0x00, 0x00, 0x00, 0x10, 0x01]).is_err()); // uint32 truncated bytes

        // push_der_len medium branch (0x80..=0xff)
        let mut der_buf = Vec::new();
        push_der_len(&mut der_buf, 140);
        assert_eq!(der_buf, vec![0x81, 140]);

        // MobilePasskeyLogin edge errors
        let bad_req = MobilePasskeyRequest {
            code_challenge: "short".to_string(),
            code_challenge_method: "plain".to_string(),
            state: "short".to_string(),
        };
        assert!(MobilePasskeyLogin::validate_request(&bad_req, &rp).is_err());
        let http_rp = RelyingPartyConfig::from_host(HttpProtocol::Http, "oneuptime.example.com")?;
        let other_rp = RelyingPartyConfig::from_host(HttpProtocol::Https, "other.example.com")?;
        let valid_v = "v".repeat(64);
        let valid_ctx = MobilePasskeyContext {
            code_challenge: challenge_keys::sha256_b64url(&valid_v),
            code_challenge_method: "S256".to_string(),
            state: "s".repeat(48),
            server_origin: rp.origin.clone(),
        };
        mem.set(
            &challenge_keys::mobile_passkey_challenge("bad-json"),
            "{bad".to_string(),
            Duration::from_secs(10),
        )
        .await?;
        assert!(
            MobilePasskeyLogin::consume_challenge_context(&mem, "bad-json", &rp)
                .await
                .is_err()
        );
        MobilePasskeyLogin::store_challenge_context(&mem, "wrong-origin", &valid_ctx).await?;
        assert!(
            MobilePasskeyLogin::consume_challenge_context(&mem, "wrong-origin", &other_rp)
                .await
                .is_err()
        );
        assert!(MobilePasskeyLogin::create_authorization_code(
            &mem,
            &Uuid::new_v4().to_string(),
            &valid_ctx,
            &http_rp
        )
        .await
        .is_err());
        assert!(MobilePasskeyLogin::create_authorization_code(
            &mem,
            &Uuid::new_v4().to_string(),
            &valid_ctx,
            &other_rp
        )
        .await
        .is_err());
        assert!(MobilePasskeyLogin::exchange_authorization_code(
            &mem,
            &MobilePasskeyExchangeRequest {
                code: "short".to_string(),
                code_verifier: valid_v.clone(),
                state: "s".repeat(48),
            },
            &rp
        )
        .await
        .is_err());

        // Stored code with non-UUID userId fails cleanly
        let fake_code = generate_webauthn_challenge();
        mem.set(
            &challenge_keys::mobile_passkey_code(&fake_code),
            json!({
                "codeChallenge": valid_ctx.code_challenge,
                "codeChallengeMethod": "S256",
                "state": valid_ctx.state,
                "serverOrigin": rp.origin,
                "userId": "not-a-uuid",
            })
            .to_string(),
            Duration::from_secs(60),
        )
        .await?;
        assert!(MobilePasskeyLogin::exchange_authorization_code(
            &mem,
            &MobilePasskeyExchangeRequest {
                code: fake_code,
                code_verifier: valid_v,
                state: valid_ctx.state,
            },
            &rp,
        )
        .await
        .is_err());

        Ok(())
    }

    #[test]
    fn a_browser_registration_is_read_as_simplewebauthn_reads_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let origin = "https://oneuptime.example.com";
        let client_data = json!({ "type": "webauthn.create", "challenge": "c", "origin": origin });
        let auth_data = build_auth_data("oneuptime.example.com", 0x45, 0, Some((b"key", &[0xa0])));
        let none = attestation_object("none", &[0xa0], &auth_data);
        let good = browser_registration(&client_data, &none);
        let read = RegistrationResponsePayload::from_browser_json(&good).ok_or("read")?;
        let expected = RegistrationResponsePayload {
            id: "a2V5".to_string(),
            client_data_json_b64: URL_SAFE_NO_PAD.encode(client_data.to_string()),
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
            attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&none)),
            transports: vec!["usb".to_string(), "nfc".to_string()],
        };
        assert_eq!(read, expected);
        let without_transports = with(&good, "/response/transports", json!(null));
        let read = RegistrationResponsePayload::from_browser_json(&without_transports);
        assert_eq!(read.map(|r| r.transports), Some(Vec::new()));

        // A statement holding a list, as `packed` with certificates does,
        // is read; what it attests is the attestation check's to judge.
        let mut packed = Vec::new();
        encode_cbor_uint(5, 2, &mut packed);
        encode_cbor_text("sig", &mut packed);
        encode_cbor_bytes(b"signature", &mut packed);
        encode_cbor_text("x5c", &mut packed);
        encode_cbor_uint(4, 1, &mut packed);
        encode_cbor_bytes(b"certificate", &mut packed);
        let packed = attestation_object("packed", &packed, &auth_data);
        let read = RegistrationResponsePayload::from_browser_json(&browser_registration(
            &client_data,
            &packed,
        ));
        assert_eq!(
            read.map(|r| r.authenticator_data_b64),
            Some(expected.authenticator_data_b64)
        );

        let refused = |credential: Value| {
            RegistrationResponsePayload::from_browser_json(&credential).is_none()
        };
        assert!(refused(json!("unreadable")));
        assert!(refused(with(&good, "/id", json!(""))));
        assert!(refused(with(&good, "/rawId", json!("b3RoZXI"))));
        assert!(refused(with(&good, "/type", json!("password"))));
        assert!(refused(with(&good, "/response/clientDataJSON", json!(7))));
        assert!(refused(with(
            &good,
            "/response/attestationObject",
            json!(7)
        )));
        assert!(refused(with(
            &good,
            "/response/attestationObject",
            json!("!!")
        )));
        let number = URL_SAFE_NO_PAD.encode([0x01]);
        assert!(refused(with(
            &good,
            "/response/attestationObject",
            json!(number)
        )));
        let mut text_auth_data = Vec::new();
        encode_cbor_uint(5, 1, &mut text_auth_data);
        encode_cbor_text("authData", &mut text_auth_data);
        encode_cbor_text("not bytes", &mut text_auth_data);
        let text_auth_data = URL_SAFE_NO_PAD.encode(text_auth_data);
        assert!(refused(with(
            &good,
            "/response/attestationObject",
            json!(text_auth_data)
        )));

        // simplewebauthn's token binding statuses for a registration.
        for (status, is_read) in [
            (json!({ "status": "present" }), true),
            (json!({ "status": "supported" }), true),
            (json!({ "status": "not-supported" }), true),
            (json!({ "status": "notSupported" }), false),
            (json!("present"), false),
        ] {
            let bound = json!({
                "type": "webauthn.create",
                "challenge": "c",
                "origin": origin,
                "tokenBinding": status,
            });
            let read = RegistrationResponsePayload::from_browser_json(&browser_registration(
                &bound, &none,
            ));
            assert_eq!(read.is_some(), is_read, "{bound}");
        }

        // `parseBackupFlags`: backed up (BS) only when it can be (BE).
        for (flags, is_read) in [(0x45 | 0x10, false), (0x45 | 0x18, true)] {
            let auth_data =
                build_auth_data("oneuptime.example.com", flags, 0, Some((b"key", &[0xa0])));
            let object = attestation_object("none", &[0xa0], &auth_data);
            let read = RegistrationResponsePayload::from_browser_json(&browser_registration(
                &client_data,
                &object,
            ));
            assert_eq!(read.is_some(), is_read, "{flags:#x}");
        }
        Ok(())
    }

    #[test]
    fn a_browser_assertion_is_read_as_simplewebauthn_reads_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let client_data = |binding: Value| {
            let data = json!({
                "type": "webauthn.get",
                "challenge": "c",
                "origin": "https://oneuptime.example.com",
                "tokenBinding": binding,
            });
            URL_SAFE_NO_PAD.encode(data.to_string())
        };
        let assertion = |user_handle: Value| {
            json!({
                "id": "a2V5",
                "rawId": "a2V5",
                "type": "public-key",
                "response": {
                    "clientDataJSON": client_data(json!(null)),
                    "authenticatorData": "AAAA=",
                    "signature": "c2ln",
                    "userHandle": user_handle,
                },
            })
        };
        let read = AuthenticationAssertionPayload::from_browser_json(&assertion(json!("dXNlcg")))
            .ok_or("read")?;
        assert_eq!(read.user_handle_b64.as_deref(), Some("dXNlcg"));
        assert_eq!(read.authenticator_data_b64, "AAAA");
        assert_eq!(read.signature_b64, "c2ln");
        for none in [json!(null), json!(false), json!(0), json!("")] {
            let read = AuthenticationAssertionPayload::from_browser_json(&assertion(none.clone()));
            assert_eq!(read.map(|r| r.user_handle_b64), Some(None), "{none}");
        }
        for refused in [json!(true), json!(5), json!([]), json!({})] {
            let read =
                AuthenticationAssertionPayload::from_browser_json(&assertion(refused.clone()));
            assert!(read.is_none(), "{refused}");
        }
        let good = assertion(json!(null));
        for pointer in ["/response/authenticatorData", "/response/signature"] {
            let read =
                AuthenticationAssertionPayload::from_browser_json(&with(&good, pointer, json!(1)));
            assert!(read.is_none(), "{pointer}");
        }

        // simplewebauthn's token binding statuses for an assertion.
        for (status, is_read) in [("notSupported", true), ("not-supported", false)] {
            let bound = with(
                &good,
                "/response/clientDataJSON",
                json!(client_data(json!({ "status": status }))),
            );
            let read = AuthenticationAssertionPayload::from_browser_json(&bound);
            assert_eq!(read.is_some(), is_read, "{status}");
        }

        // `parseBackupFlags`, on the data the assertion carries.
        let mut backed_up = vec![0u8; 37];
        backed_up[32] = 0x01 | 0x10;
        let backed_up = URL_SAFE_NO_PAD.encode(backed_up);
        let read = AuthenticationAssertionPayload::from_browser_json(&with(
            &good,
            "/response/authenticatorData",
            json!(backed_up),
        ));
        assert!(read.is_none());
        Ok(())
    }

    #[test]
    fn cbor_reads_text_and_lists_and_refuses_what_no_webauthn_item_is() {
        let decodes = |bytes: &[u8]| decode_cbor(bytes, &mut 0).is_ok();
        assert!(decodes(&[0x62, b'o', b'k']));
        assert!(!decodes(&[0x62, 0xff, 0xfe])); // text that is not UTF-8
        assert!(!decodes(&[0x62, b'o'])); // truncated text
        assert!(!decodes(&[0x98, 65])); // a list of more than 64
        assert!(!decodes(&[0x82, 0x01])); // a list missing an item
        assert!(!decodes(&[0xf5])); // a simple value, no WebAuthn item's

        // Nesting: eight lists deep is read, nine is refused.
        assert!(decodes(&[vec![0x81; 8], vec![0x01]].concat()));
        assert!(!decodes(&[vec![0x81; 9], vec![0x01]].concat()));
        // A tower of maps as tall as a request body could make is refused,
        // not followed down until the stack runs out.
        let tower: Vec<u8> = std::iter::repeat_n([0xa1, 0x01], 1_000_000)
            .flatten()
            .collect();
        assert!(!decodes(&tower));
    }

    fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + body.len());
        out.push(tag);
        if body.len() < 0x80 {
            out.push(body.len() as u8);
        } else if body.len() <= 0xff {
            out.push(0x81);
            out.push(body.len() as u8);
        } else {
            out.push(0x82);
            out.push(((body.len() >> 8) & 0xff) as u8);
            out.push((body.len() & 0xff) as u8);
        }
        out.extend_from_slice(body);
        out
    }

    fn build_self_signed_p256_cert_der(
        kp: &EcdsaKeyPair,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        // ecdsa-with-SHA256 OID: 1.2.840.10045.4.3.2
        const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
        const OID_EC_PUB: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
        const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
        const OID_CN: &[u8] = &[0x55, 0x04, 0x03];

        let sig_alg = der_tlv(0x30, &der_tlv(0x06, OID_ECDSA_SHA256));
        let name = {
            let mut atv = der_tlv(0x06, OID_CN);
            atv.extend_from_slice(&der_tlv(0x0c, b"Test Attestation CA"));
            der_tlv(0x30, &der_tlv(0x31, &der_tlv(0x30, &atv)))
        };
        let validity = {
            let mut b = der_tlv(0x17, b"250101000000Z");
            b.extend_from_slice(&der_tlv(0x17, b"350101000000Z"));
            der_tlv(0x30, &b)
        };
        let spki = {
            let mut alg = der_tlv(0x06, OID_EC_PUB);
            alg.extend_from_slice(&der_tlv(0x06, OID_P256));
            let mut bits = Vec::with_capacity(1 + kp.public_key().as_ref().len());
            bits.push(0x00);
            bits.extend_from_slice(kp.public_key().as_ref());
            let mut body = der_tlv(0x30, &alg);
            body.extend_from_slice(&der_tlv(0x03, &bits));
            der_tlv(0x30, &body)
        };
        let mut tbs_body = Vec::new();
        tbs_body.extend_from_slice(&der_tlv(0xa0, &der_tlv(0x02, &[0x02])));
        tbs_body.extend_from_slice(&der_tlv(0x02, &[0x01]));
        tbs_body.extend_from_slice(&sig_alg);
        tbs_body.extend_from_slice(&name);
        tbs_body.extend_from_slice(&validity);
        tbs_body.extend_from_slice(&name);
        tbs_body.extend_from_slice(&spki);
        let tbs = der_tlv(0x30, &tbs_body);

        let sig = kp
            .sign(&SystemRandom::new(), &tbs)
            .map_err(|_| "sign cert")?;
        let mut sig_bits = Vec::with_capacity(1 + sig.as_ref().len());
        sig_bits.push(0x00);
        sig_bits.extend_from_slice(sig.as_ref());

        let mut cert_body = Vec::new();
        cert_body.extend_from_slice(&tbs);
        cert_body.extend_from_slice(&sig_alg);
        cert_body.extend_from_slice(&der_tlv(0x03, &sig_bits));
        Ok(der_tlv(0x30, &cert_body))
    }

    #[tokio::test]
    async fn webauthn_registration_verifies_none_packed_self_packed_x5c_and_fido_u2f_attestation(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = InMemoryChallengeStore::new();
        let rp = RelyingPartyConfig::from_host(HttpProtocol::Https, "oneuptime.example.com")?;
        let user_id = Uuid::new_v4().to_string();
        let rng = SystemRandom::new();

        // Credential key pair (ES256 P-256)
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .map_err(|_| "gen cred key")?;
        let cred_kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())
            .map_err(|_| "parse cred key")?;
        let pub_bytes = cred_kp.public_key().as_ref();
        let cose_key = encode_es256_cose_key(pub_bytes);
        let cred_id = b"att-test-cred-id";
        let cred_id_b64 = URL_SAFE_NO_PAD.encode(cred_id);
        let auth_data = build_auth_data(&rp.rp_id, 0x45, 1, Some((cred_id, &cose_key)));

        // Attestation CA key pair (ES256 P-256) + DER X.509 certificate
        let att_pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .map_err(|_| "gen att key")?;
        let att_kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, att_pkcs8.as_ref())
            .map_err(|_| "parse att key")?;
        let att_cert_der = build_self_signed_p256_cert_der(&att_kp)?;

        let make_cd = |challenge: &str| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
            Ok(serde_json::to_vec(&json!({
                "type": "webauthn.create",
                "challenge": challenge,
                "origin": rp.origin,
            }))?)
        };

        // 1. `none` with empty attStmt -> OK
        let (_, ch) =
            generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
        let cd = make_cd(&ch)?;
        let none_ok = attestation_object("none", &[0xa0], &auth_data);
        let payload = RegistrationResponsePayload {
            id: cred_id_b64.clone(),
            client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
            attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&none_ok)),
            transports: vec![],
        };
        assert!(
            verify_registration_response(&store, &rp, &user_id, &payload)
                .await
                .is_ok()
        );

        // 2. `none` with non-empty attStmt -> REJECTED
        let (_, ch) =
            generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
        let cd = make_cd(&ch)?;
        let mut non_empty = Vec::new();
        encode_cbor_uint(5, 1, &mut non_empty);
        encode_cbor_text("sig", &mut non_empty);
        encode_cbor_bytes(b"bogus", &mut non_empty);
        let none_bad = attestation_object("none", &non_empty, &auth_data);
        let payload = RegistrationResponsePayload {
            id: cred_id_b64.clone(),
            client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
            attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&none_bad)),
            transports: vec![],
        };
        assert!(
            verify_registration_response(&store, &rp, &user_id, &payload)
                .await
                .is_err()
        );

        // 3. `packed` self-attestation -> OK when valid, REJECTED when tampered or wrong alg
        let (_, ch) =
            generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
        let cd = make_cd(&ch)?;
        let mut signed = auth_data.clone();
        signed.extend_from_slice(&Sha256::digest(&cd));
        let self_sig = cred_kp.sign(&rng, &signed).map_err(|_| "self sign")?;
        let mut packed_self_stmt = Vec::new();
        encode_cbor_uint(5, 2, &mut packed_self_stmt);
        encode_cbor_text("alg", &mut packed_self_stmt);
        encode_cbor_int(-7, &mut packed_self_stmt);
        encode_cbor_text("sig", &mut packed_self_stmt);
        encode_cbor_bytes(self_sig.as_ref(), &mut packed_self_stmt);
        let packed_self = attestation_object("packed", &packed_self_stmt, &auth_data);
        let payload = RegistrationResponsePayload {
            id: cred_id_b64.clone(),
            client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
            attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&packed_self)),
            transports: vec![],
        };
        assert!(
            verify_registration_response(&store, &rp, &user_id, &payload)
                .await
                .is_ok()
        );

        // Tampered packed self-attestation signature -> REJECTED
        let (_, ch) =
            generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
        let cd = make_cd(&ch)?;
        let mut bad_stmt = Vec::new();
        encode_cbor_uint(5, 2, &mut bad_stmt);
        encode_cbor_text("alg", &mut bad_stmt);
        encode_cbor_int(-7, &mut bad_stmt);
        encode_cbor_text("sig", &mut bad_stmt);
        encode_cbor_bytes(b"tampered-signature", &mut bad_stmt);
        let packed_bad = attestation_object("packed", &bad_stmt, &auth_data);
        let payload = RegistrationResponsePayload {
            id: cred_id_b64.clone(),
            client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
            attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&packed_bad)),
            transports: vec![],
        };
        assert!(
            verify_registration_response(&store, &rp, &user_id, &payload)
                .await
                .is_err()
        );

        // 4. `packed` full x5c attestation -> OK when signed by leaf cert, REJECTED when tampered
        let (_, ch) =
            generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
        let cd = make_cd(&ch)?;
        let mut signed = auth_data.clone();
        signed.extend_from_slice(&Sha256::digest(&cd));
        let x5c_sig = att_kp.sign(&rng, &signed).map_err(|_| "x5c sign")?;
        let mut x5c_stmt = Vec::new();
        encode_cbor_uint(5, 3, &mut x5c_stmt);
        encode_cbor_text("alg", &mut x5c_stmt);
        encode_cbor_int(-7, &mut x5c_stmt);
        encode_cbor_text("sig", &mut x5c_stmt);
        encode_cbor_bytes(x5c_sig.as_ref(), &mut x5c_stmt);
        encode_cbor_text("x5c", &mut x5c_stmt);
        encode_cbor_uint(4, 1, &mut x5c_stmt);
        encode_cbor_bytes(&att_cert_der, &mut x5c_stmt);
        let packed_x5c = attestation_object("packed", &x5c_stmt, &auth_data);
        let payload = RegistrationResponsePayload {
            id: cred_id_b64.clone(),
            client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
            attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&packed_x5c)),
            transports: vec![],
        };
        assert!(
            verify_registration_response(&store, &rp, &user_id, &payload)
                .await
                .is_ok()
        );

        // 5. `fido-u2f` attestation -> OK when valid, REJECTED when tampered
        let (_, ch) =
            generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
        let cd = make_cd(&ch)?;
        let mut u2f_signed = Vec::new();
        u2f_signed.push(0x00);
        u2f_signed.extend_from_slice(&Sha256::digest(rp.rp_id.as_bytes()));
        u2f_signed.extend_from_slice(&Sha256::digest(&cd));
        u2f_signed.extend_from_slice(cred_id);
        u2f_signed.extend_from_slice(pub_bytes);
        let u2f_sig = att_kp.sign(&rng, &u2f_signed).map_err(|_| "u2f sign")?;
        let mut u2f_stmt = Vec::new();
        encode_cbor_uint(5, 2, &mut u2f_stmt);
        encode_cbor_text("sig", &mut u2f_stmt);
        encode_cbor_bytes(u2f_sig.as_ref(), &mut u2f_stmt);
        encode_cbor_text("x5c", &mut u2f_stmt);
        encode_cbor_uint(4, 1, &mut u2f_stmt);
        encode_cbor_bytes(&att_cert_der, &mut u2f_stmt);
        let u2f_ok = attestation_object("fido-u2f", &u2f_stmt, &auth_data);
        let payload = RegistrationResponsePayload {
            id: cred_id_b64.clone(),
            client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
            attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&u2f_ok)),
            transports: vec![],
        };
        assert!(
            verify_registration_response(&store, &rp, &user_id, &payload)
                .await
                .is_ok()
        );

        // 6. Unknown attestation format -> REJECTED
        let (_, ch) =
            generate_registration_options(&store, &rp, &user_id, "a@e.com", "A", true, &[]).await?;
        let cd = make_cd(&ch)?;
        let unknown_fmt = attestation_object("bogus-fmt", &[0xa0], &auth_data);
        let payload = RegistrationResponsePayload {
            id: cred_id_b64,
            client_data_json_b64: URL_SAFE_NO_PAD.encode(&cd),
            authenticator_data_b64: URL_SAFE_NO_PAD.encode(&auth_data),
            attestation_object_b64: Some(URL_SAFE_NO_PAD.encode(&unknown_fmt)),
            transports: vec![],
        };
        assert!(
            verify_registration_response(&store, &rp, &user_id, &payload)
                .await
                .is_err()
        );

        Ok(())
    }

    #[test]
    fn attestation_object_and_packed_u2f_error_paths_are_rejected_cleanly(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let auth_data = vec![0x11_u8; 40];
        let client_data = br#"{"type":"webauthn.create"}"#;
        let rp_id_hash = [0x22_u8; 32];
        let cred_id = b"cred-1";
        let es256_key = CosePublicKey::Es256 {
            uncompressed_point: {
                let mut pt = vec![0x04_u8];
                pt.extend_from_slice(&[0x33_u8; 64]);
                pt
            },
        };
        let rs256_key = CosePublicKey::Rs256 {
            pkcs1_der: vec![0x30, 0x05],
        };
        let ed_key = CosePublicKey::Ed25519 {
            public_key: vec![0x44_u8; 32],
        };

        // 1. Non-map CBOR & trailing bytes after CBOR map.
        let mut arr_cbor = Vec::new();
        encode_cbor_uint(4, 0, &mut arr_cbor);
        assert!(verify_attestation_object(
            &arr_cbor,
            &auth_data,
            client_data,
            &rp_id_hash,
            cred_id,
            &es256_key
        )
        .is_err());

        let mut trailing = attestation_object("none", &[0xa0], &auth_data);
        trailing.push(0x00);
        assert!(verify_attestation_object(
            &trailing,
            &auth_data,
            client_data,
            &rp_id_hash,
            cred_id,
            &es256_key
        )
        .is_err());

        // 2. Missing fmt / attStmt / authData / mismatched authData / extra ignored key.
        let mut missing_fmt = Vec::new();
        encode_cbor_uint(5, 3, &mut missing_fmt);
        encode_cbor_text("extra", &mut missing_fmt);
        encode_cbor_uint(0, 1, &mut missing_fmt);
        encode_cbor_text("attStmt", &mut missing_fmt);
        missing_fmt.push(0xa0);
        encode_cbor_text("authData", &mut missing_fmt);
        encode_cbor_bytes(&auth_data, &mut missing_fmt);
        assert!(verify_attestation_object(
            &missing_fmt,
            &auth_data,
            client_data,
            &rp_id_hash,
            cred_id,
            &es256_key
        )
        .is_err());

        let mut missing_stmt = Vec::new();
        encode_cbor_uint(5, 2, &mut missing_stmt);
        encode_cbor_text("fmt", &mut missing_stmt);
        encode_cbor_text("none", &mut missing_stmt);
        encode_cbor_text("authData", &mut missing_stmt);
        encode_cbor_bytes(&auth_data, &mut missing_stmt);
        assert!(verify_attestation_object(
            &missing_stmt,
            &auth_data,
            client_data,
            &rp_id_hash,
            cred_id,
            &es256_key
        )
        .is_err());

        let mut missing_ad = Vec::new();
        encode_cbor_uint(5, 2, &mut missing_ad);
        encode_cbor_text("fmt", &mut missing_ad);
        encode_cbor_text("none", &mut missing_ad);
        encode_cbor_text("attStmt", &mut missing_ad);
        missing_ad.push(0xa0);
        assert!(verify_attestation_object(
            &missing_ad,
            &auth_data,
            client_data,
            &rp_id_hash,
            cred_id,
            &es256_key
        )
        .is_err());

        let wrong_ad = attestation_object("none", &[0xa0], b"different-auth-data");
        assert!(verify_attestation_object(
            &wrong_ad,
            &auth_data,
            client_data,
            &rp_id_hash,
            cred_id,
            &es256_key
        )
        .is_err());

        // 3. Packed attestation rejections: ecdaaKeyId, missing alg, missing sig, bad x5c shapes,
        //    alg mismatch on self-attestation, and bad x5c signatures across P-384 / Ed25519 / RSA / unknown alg.
        let cd_hash = Sha256::digest(client_data);
        let ecdaa = vec![(
            CborItem::Text("ecdaaKeyId".into()),
            CborItem::Bytes(vec![1]),
        )];
        assert!(verify_packed_attestation(&ecdaa, &auth_data, &cd_hash, &es256_key).is_err());
        assert!(verify_packed_attestation(&[], &auth_data, &cd_hash, &es256_key).is_err());

        let no_sig = vec![(CborItem::Text("alg".into()), CborItem::Int(-7))];
        assert!(verify_packed_attestation(&no_sig, &auth_data, &cd_hash, &es256_key).is_err());

        let bad_x5c_not_arr = vec![
            (CborItem::Text("alg".into()), CborItem::Int(-7)),
            (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
            (CborItem::Text("x5c".into()), CborItem::Int(0)),
        ];
        assert!(
            verify_packed_attestation(&bad_x5c_not_arr, &auth_data, &cd_hash, &es256_key).is_err()
        );

        let empty_x5c = vec![
            (CborItem::Text("alg".into()), CborItem::Int(-7)),
            (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
            (CborItem::Text("x5c".into()), CborItem::Array(vec![])),
        ];
        assert!(verify_packed_attestation(&empty_x5c, &auth_data, &cd_hash, &es256_key).is_err());

        let malformed_second_cert = vec![
            (CborItem::Text("alg".into()), CborItem::Int(-7)),
            (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
            (
                CborItem::Text("x5c".into()),
                CborItem::Array(vec![CborItem::Bytes(vec![1]), CborItem::Bytes(vec![])]),
            ),
        ];
        assert!(verify_packed_attestation(
            &malformed_second_cert,
            &auth_data,
            &cd_hash,
            &es256_key
        )
        .is_err());

        // Self-attestation algorithm mismatch for ES256 / RS256 / Ed25519.
        let wrong_alg_es256 = vec![
            (CborItem::Text("alg".into()), CborItem::Int(-8)),
            (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
        ];
        assert!(
            verify_packed_attestation(&wrong_alg_es256, &auth_data, &cd_hash, &es256_key).is_err()
        );
        assert!(
            verify_packed_attestation(&wrong_alg_es256, &auth_data, &cd_hash, &rs256_key).is_err()
        );
        let wrong_alg_ed = vec![
            (CborItem::Text("alg".into()), CborItem::Int(-7)),
            (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
        ];
        assert!(verify_packed_attestation(&wrong_alg_ed, &auth_data, &cd_hash, &ed_key).is_err());

        // Helper building a minimal DER X.509 cert carrying any SubjectPublicKeyInfo bytes.
        let cert_with_spki = |spki: Vec<u8>| -> Vec<u8> {
            let sig_alg = der_tlv(
                0x30,
                &der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]),
            );
            let name = der_tlv(0x30, &[]);
            let validity = {
                let mut b = der_tlv(0x17, b"250101000000Z");
                b.extend_from_slice(&der_tlv(0x17, b"350101000000Z"));
                der_tlv(0x30, &b)
            };
            let mut tbs_body = Vec::new();
            tbs_body.extend_from_slice(&der_tlv(0xa0, &der_tlv(0x02, &[0x02])));
            tbs_body.extend_from_slice(&der_tlv(0x02, &[0x01]));
            tbs_body.extend_from_slice(&sig_alg);
            tbs_body.extend_from_slice(&name);
            tbs_body.extend_from_slice(&validity);
            tbs_body.extend_from_slice(&name);
            tbs_body.extend_from_slice(&spki);
            let mut cert = der_tlv(0x30, &tbs_body);
            cert.extend_from_slice(&sig_alg);
            cert.extend_from_slice(&der_tlv(0x03, &[0x00, 0x01]));
            der_tlv(0x30, &cert)
        };
        let ed_spki = {
            let alg = der_tlv(0x30, &der_tlv(0x06, &[0x2b, 0x65, 0x70]));
            let mut bits = vec![0x00_u8];
            bits.extend_from_slice(&[0x55_u8; 32]);
            let mut body = alg;
            body.extend_from_slice(&der_tlv(0x03, &bits));
            der_tlv(0x30, &body)
        };
        let p384_spki = {
            let mut alg_inner = der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]);
            alg_inner.extend_from_slice(&der_tlv(0x06, &[0x2b, 0x81, 0x04, 0x00, 0x22]));
            let mut bits = vec![0x00_u8, 0x04];
            bits.extend_from_slice(&[0x66_u8; 96]);
            let mut body = der_tlv(0x30, &alg_inner);
            body.extend_from_slice(&der_tlv(0x03, &bits));
            der_tlv(0x30, &body)
        };
        let rsa_spki = {
            let mut alg_inner = der_tlv(
                0x06,
                &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01],
            );
            alg_inner.extend_from_slice(&[0x05, 0x00]);
            let mut bits = vec![0x00_u8];
            bits.extend_from_slice(&der_tlv(0x30, &der_tlv(0x02, &[0x01])));
            let mut body = der_tlv(0x30, &alg_inner);
            body.extend_from_slice(&der_tlv(0x03, &bits));
            der_tlv(0x30, &body)
        };
        let ed_cert_der = cert_with_spki(ed_spki);
        let p384_cert_der = cert_with_spki(p384_spki);
        let rsa_cert_der = cert_with_spki(rsa_spki);

        // x5c signature failure with Ed25519, P-384, RSA, and mismatched alg certificates.
        for (alg, cert_der) in [
            (-8, &ed_cert_der),
            (-35, &p384_cert_der),
            (-257, &rsa_cert_der),
            (-999, &ed_cert_der),
        ] {
            let x5c = vec![
                (CborItem::Text("alg".into()), CborItem::Int(alg)),
                (
                    CborItem::Text("sig".into()),
                    CborItem::Bytes(vec![0xaa; 64]),
                ),
                (
                    CborItem::Text("x5c".into()),
                    CborItem::Array(vec![CborItem::Bytes(cert_der.clone())]),
                ),
            ];
            assert!(verify_packed_attestation(&x5c, &auth_data, &cd_hash, &es256_key).is_err());
        }

        // 4. fido-u2f attestation rejections: non-ES256 key, malformed point, missing sig, bad x5c,
        //    non-P256 cert, and bad signature.
        assert!(verify_fido_u2f_attestation(&[], &rp_id_hash, &cd_hash, cred_id, &ed_key).is_err());
        let bad_pt = CosePublicKey::Es256 {
            uncompressed_point: vec![0x02; 33],
        };
        assert!(verify_fido_u2f_attestation(&[], &rp_id_hash, &cd_hash, cred_id, &bad_pt).is_err());
        assert!(
            verify_fido_u2f_attestation(&[], &rp_id_hash, &cd_hash, cred_id, &es256_key).is_err()
        );

        let u2f_no_x5c = vec![(CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2]))];
        assert!(verify_fido_u2f_attestation(
            &u2f_no_x5c,
            &rp_id_hash,
            &cd_hash,
            cred_id,
            &es256_key
        )
        .is_err());

        let u2f_empty_cert = vec![
            (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
            (
                CborItem::Text("x5c".into()),
                CborItem::Array(vec![CborItem::Bytes(vec![])]),
            ),
        ];
        assert!(verify_fido_u2f_attestation(
            &u2f_empty_cert,
            &rp_id_hash,
            &cd_hash,
            cred_id,
            &es256_key
        )
        .is_err());

        // Non-P256 cert (Ed25519) rejected for fido-u2f.
        let u2f_wrong_cert = vec![
            (CborItem::Text("sig".into()), CborItem::Bytes(vec![1, 2])),
            (
                CborItem::Text("x5c".into()),
                CborItem::Array(vec![CborItem::Bytes(ed_cert_der)]),
            ),
        ];
        assert!(verify_fido_u2f_attestation(
            &u2f_wrong_cert,
            &rp_id_hash,
            &cd_hash,
            cred_id,
            &es256_key
        )
        .is_err());

        // Valid P-256 cert with bad signature rejected for fido-u2f.
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .map_err(|_| "gen p256")?;
        let p256_kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())
            .map_err(|_| "parse p256")?;
        let p256_cert_der = build_self_signed_p256_cert_der(&p256_kp)?;
        let u2f_bad_sig = vec![
            (
                CborItem::Text("sig".into()),
                CborItem::Bytes(vec![0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01]),
            ),
            (
                CborItem::Text("x5c".into()),
                CborItem::Array(vec![CborItem::Bytes(p256_cert_der)]),
            ),
        ];
        assert!(verify_fido_u2f_attestation(
            &u2f_bad_sig,
            &rp_id_hash,
            &cd_hash,
            cred_id,
            &es256_key
        )
        .is_err());

        Ok(())
    }
}
