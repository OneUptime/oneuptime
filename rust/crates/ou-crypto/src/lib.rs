//! Encryption-at-rest, password hashing, constant-time secret comparison,
//! token signing key derivation, and inline image access token parity with
//! OneUptime's Node.js `packages/Common/Server/Utils/*` modules.

use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use md5::{Digest as _, Md5};
use rand::RngCore;
use scrypt::{scrypt, Params as ScryptParams};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::borrow::Cow;
use subtle::ConstantTimeEq;
use thiserror::Error;

type Aes256CbcEnc = cbc::Encryptor<aes::Aes256>;
type Aes256CbcDec = cbc::Decryptor<aes::Aes256>;

/// Computes the 32-byte SHA-256 digest of `data`.
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Computes the lowercase 64-character hex SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(sha256_bytes(data))
}

/// Computes the base64url (no padding) SHA-256 digest of `data`.
pub fn sha256_base64url(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(sha256_bytes(data))
}

/// Computes the base64 MD5 digest of `data`, as a `Content-MD5` header carries it: it finds what
/// was damaged on its way, not what somebody changed.
pub fn md5_base64(data: &[u8]) -> String {
    STANDARD.encode(Md5::digest(data))
}

/// Infallible RFC 2104 HMAC-SHA256 (accepts any key length without error branches).
pub fn hmac_sha256_bytes(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        let hashed = Sha256::digest(key);
        block[..32].copy_from_slice(&hashed);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= block[i];
        opad[i] ^= block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer.finalize());
    out
}

/// Lowercase 64-character hex RFC 2104 HMAC-SHA256 of `data` keyed by `key`.
pub fn hmac_sha256_hex(key: &[u8], data: &[u8]) -> String {
    hex::encode(hmac_sha256_bytes(key, data))
}

/// Base64url (no padding) RFC 2104 HMAC-SHA256 of `data` keyed by `key`.
pub fn hmac_sha256_base64url(key: &[u8], data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(hmac_sha256_bytes(key, data))
}

/// Constant base64 prefix of `"Salted__"` OpenSSL ciphertext headers.
pub const ENCRYPTED_VALUE_PREFIX: &str = "U2FsdGVkX1";

const SALTED_HEADER: &[u8; 8] = b"Salted__";
const SALT_LEN: usize = 8;
const SCRYPT_DEFAULT_N: u32 = 16_384;
const SCRYPT_DEFAULT_R: u32 = 8;
const SCRYPT_DEFAULT_P: u32 = 1;

/// Cryptographic operation errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CryptoError {
    /// Decryption or UTF-8 validation failed (`Malformed UTF-8 data`).
    #[error("Malformed UTF-8 data")]
    MalformedCiphertext,
    /// Encrypted value could not be read because no encryption secret was configured.
    #[error("missing encryption secret")]
    MissingSecret,
    /// Ciphertext could not be decrypted with the current or previous encryption secret.
    #[error("ciphertext could not be decrypted with the configured encryption secret")]
    UnreadableCiphertext,
    /// Password hashing or verification failed due to missing salt or invalid params.
    #[error("invalid password hash input: {0}")]
    InvalidPasswordInput(String),
    /// JWT token was malformed or signature verification failed.
    #[error("invalid JWT: {0}")]
    InvalidJwt(String),
}

// ============================================================================
// 1. OpenSSL / crypto-js SaltedAES-256-CBC Parity (Encryption.ts / SaltedAES.ts)
// ============================================================================

/// Derives the 64-ASCII-byte hex passphrase used by `SaltedAES.passphraseOf`.
pub fn passphrase_of(secret: &str) -> Vec<u8> {
    let digest = Sha256::digest(secret.as_bytes());
    hex::encode(digest).into_bytes()
}

/// OpenSSL `EVP_BytesToKey` (MD5, 1 round) deriving 32-byte AES-256 key and 16-byte IV.
pub fn evp_bytes_to_key(passphrase: &[u8], salt: &[u8; 8]) -> ([u8; 32], [u8; 16]) {
    let mut h1 = Md5::new();
    h1.update(passphrase);
    h1.update(salt);
    let d1 = h1.finalize();

    let mut h2 = Md5::new();
    h2.update(d1);
    h2.update(passphrase);
    h2.update(salt);
    let d2 = h2.finalize();

    let mut h3 = Md5::new();
    h3.update(d2);
    h3.update(passphrase);
    h3.update(salt);
    let d3 = h3.finalize();

    let mut key = [0u8; 32];
    key[..16].copy_from_slice(&d1);
    key[16..].copy_from_slice(&d2);
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&d3);
    (key, iv)
}

/// Encrypts `plaintext` with a random 8-byte salt using `SaltedAES` parity (`Encryption.encrypt`).
/// Returns `""` for empty plaintext.
pub fn encrypt(plaintext: &str, secret: &str) -> String {
    if plaintext.is_empty() {
        return String::new();
    }
    let mut salt = [0u8; SALT_LEN];
    rand::rngs::OsRng.fill_bytes(&mut salt);
    encrypt_with_salt(plaintext, secret, &salt)
}

/// Deterministic helper encrypting `plaintext` with an explicit 8-byte `salt`.
pub fn encrypt_with_salt(plaintext: &str, secret: &str, salt: &[u8; SALT_LEN]) -> String {
    if plaintext.is_empty() {
        return String::new();
    }
    let passphrase = passphrase_of(secret);
    let (key, iv) = evp_bytes_to_key(&passphrase, salt);
    let ciphertext = Aes256CbcEnc::new(&key.into(), &iv.into())
        .encrypt_padded_vec_mut::<Pkcs7>(plaintext.as_bytes());
    let mut out = Vec::with_capacity(SALTED_HEADER.len() + SALT_LEN + ciphertext.len());
    out.extend_from_slice(SALTED_HEADER);
    out.extend_from_slice(salt);
    out.extend_from_slice(&ciphertext);
    STANDARD.encode(out)
}

/// Strict `SaltedAES.decryptStrict` parity (validates strict base64, header, PKCS#7, and UTF-8).
///
/// Low-level primitive reserved for key-verification, rotation, and migration tooling (`ou-ops`,
/// `ou-setup`, `oneuptime migrate`). Production readers of stored secrets must use
/// [`read_stored_value`] or [`try_read_stored_value`].
pub fn decrypt_strict(ciphertext_b64: &str, secret: &str) -> Option<String> {
    if !ciphertext_b64.len().is_multiple_of(4) || ciphertext_b64.is_empty() {
        return None;
    }
    let raw = STANDARD.decode(ciphertext_b64).ok()?;
    if raw.len() <= 16 || !(raw.len() - 16).is_multiple_of(16) || &raw[..8] != SALTED_HEADER {
        return None;
    }
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&raw[8..16]);
    let passphrase = passphrase_of(secret);
    let (key, iv) = evp_bytes_to_key(&passphrase, &salt);
    let decrypted = Aes256CbcDec::new(&key.into(), &iv.into())
        .decrypt_padded_vec_mut::<Pkcs7>(&raw[16..])
        .ok()?;
    String::from_utf8(decrypted).ok()
}

/// Returns `true` when decrypted text contains no ASCII control characters other than `\t`, `\n`, `\r`
/// (exact parity with `KeyOfCiphertext.isPlausibleText`).
pub fn is_plausible_text(text: &str) -> bool {
    !text.chars().any(|ch| {
        let cp = ch as u32;
        (cp <= 0x08) || cp == 0x0B || cp == 0x0C || (0x0E..=0x1F).contains(&cp) || cp == 0x7F
    })
}

/// Lenient `SaltedAES.decrypt` parity (crypto-js compatible unpadding).
///
/// Low-level primitive for `ou-crypto` internals and compatibility tests. Production readers of
/// stored secrets must use [`read_stored_value`] or [`try_read_stored_value`].
pub fn decrypt(ciphertext_b64: &str, secret: &str) -> Result<String, CryptoError> {
    if ciphertext_b64.is_empty() {
        return Ok(String::new());
    }
    if let Some(strict) = decrypt_strict(ciphertext_b64, secret) {
        return Ok(strict);
    }
    let before_pad = ciphertext_b64.split('=').next().unwrap_or("");
    let cleaned: String = before_pad
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '+' || c == '/' {
                c
            } else {
                'A'
            }
        })
        .collect();
    let padded_len = (cleaned.len() + 3) & !3;
    let mut padded = cleaned;
    while padded.len() < padded_len {
        padded.push('=');
    }
    let raw = STANDARD
        .decode(&padded)
        .map_err(|_| CryptoError::MalformedCiphertext)?;
    if raw.len() < 8 || &raw[..8] != SALTED_HEADER {
        return Err(CryptoError::MalformedCiphertext);
    }
    if raw.len() <= 16 {
        return Ok(String::new());
    }
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&raw[8..16]);
    let mut ct = raw[16..].to_vec();
    while !ct.len().is_multiple_of(16) {
        ct.push(0);
    }
    let passphrase = passphrase_of(secret);
    let (key, iv) = evp_bytes_to_key(&passphrase, &salt);
    let mut dec = Aes256CbcDec::new(&key.into(), &iv.into());
    let mut plain = ct;
    for chunk in plain.as_chunks_mut::<16>().0 {
        dec.decrypt_block_mut(chunk.into());
    }
    let pad_idx = (plain.len() - 1) | 3;
    let pad_byte = usize::from(plain[pad_idx.min(plain.len() - 1)]);
    if pad_byte >= plain.len() {
        return Ok(String::new());
    }
    let end = plain.len() - pad_byte;
    String::from_utf8(plain[..end].to_vec()).map_err(|_| CryptoError::MalformedCiphertext)
}

/// What a ciphertext says, read strictly ([`decrypt_strict`]) with the current secret, or else with
/// the previous one while there is one (`KeyOfCiphertext.textOf`).
fn decrypt_strict_with_rotation(
    ciphertext_b64: &str,
    current_secret: &str,
    previous_secret: Option<&str>,
) -> Option<String> {
    let current = decrypt_strict(ciphertext_b64, current_secret);
    let previous_secret = previous_secret.filter(|p| !p.is_empty() && *p != current_secret);
    let Some(previous_secret) = previous_secret else {
        return current;
    };
    if current.as_deref().is_some_and(is_plausible_text) {
        return current;
    }
    decrypt_strict(ciphertext_b64, previous_secret)
        .filter(|previous| current.is_none() || is_plausible_text(previous))
        .or(current)
}

/// Decrypts ciphertext using `current` secret with rotation fallback to `previous`
/// (`KeyOfCiphertext.textOf` / `Encryption.decrypt`).
///
/// Low-level primitive for compatibility tests. Production readers of stored secrets must use
/// [`read_stored_value`] or [`try_read_stored_value`].
pub fn decrypt_with_rotation(
    ciphertext_b64: &str,
    current_secret: &str,
    previous_secret: Option<&str>,
) -> Result<String, CryptoError> {
    if ciphertext_b64.is_empty() {
        return Ok(String::new());
    }
    match decrypt_strict_with_rotation(ciphertext_b64, current_secret, previous_secret) {
        Some(text) => Ok(text),
        None => decrypt(ciphertext_b64, current_secret),
    }
}

/// `ciphertext_b64` with the `=` at its end that base64 asks for: crypto-js reads it without.
fn with_base64_padding(ciphertext_b64: &str) -> Cow<'_, str> {
    match ciphertext_b64.len() % 4 {
        0 => Cow::Borrowed(ciphertext_b64),
        over => Cow::Owned(format!("{ciphertext_b64}{}", "=".repeat(4 - over))),
    }
}

/// Unwraps a legacy `HashedString` JSON envelope stored in a non-hashed column:
/// `'{"_type":"HashedString","value":"..."}'` (Node's
/// `EncryptedColumnValue.unwrapHashedStringEnvelope`).
///
/// Ciphertexts are base64 and never start with `'{'`, so checking for a JSON object with
/// `"_type": "HashedString"` and a string `"value"` unambiguously unwraps pre-repair rows while
/// leaving plain values and unrelated JSON strings untouched.
pub fn unwrap_hashed_string_envelope(stored: &str) -> Option<String> {
    if !stored.starts_with('{') {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(stored).ok()?;
    let obj = parsed.as_object()?;
    if obj.get("_type").and_then(serde_json::Value::as_str) != Some("HashedString") {
        return None;
    }
    obj.get("value")
        .and_then(serde_json::Value::as_str)
        .map(ToString::to_string)
}

/// A value kept encrypted at rest as its readers see it (`DatabaseService.decrypt`): our
/// ciphertext decrypted, with `previous_secret` too while one is set, and anything else as it is
/// (it was stored before its column was kept encrypted). Legacy `HashedString` JSON envelopes
/// stored before write-path unwrapping are unwrapped first.
///
/// A ciphertext is read strictly. [`decrypt`] reads about one in 250 of another secret's as a few
/// random letters, as crypto-js did: nobody may take those for the secret.
///
/// Returns the error cause when a stored ciphertext cannot be read:
/// - [`CryptoError::MissingSecret`] when `current_secret` is empty,
/// - [`CryptoError::MalformedCiphertext`] when it is no base64,
/// - [`CryptoError::UnreadableCiphertext`] when another secret sealed it, or a part of it is
///   missing.
pub fn try_read_stored_value(
    stored: &str,
    current_secret: &str,
    previous_secret: Option<&str>,
) -> Result<String, CryptoError> {
    let unwrapped = unwrap_hashed_string_envelope(stored);
    let candidate = unwrapped.as_deref().unwrap_or(stored);
    if !candidate.starts_with(ENCRYPTED_VALUE_PREFIX) {
        return Ok(candidate.to_string());
    }
    if current_secret.is_empty() {
        return Err(CryptoError::MissingSecret);
    }
    let ciphertext = with_base64_padding(candidate);
    decrypt_strict_with_rotation(&ciphertext, current_secret, previous_secret)
        // Nothing is never encrypted: what reads as nothing was read with another secret.
        .filter(|text| !text.is_empty())
        .ok_or_else(|| match STANDARD.decode(ciphertext.as_ref()) {
            Ok(_) => CryptoError::UnreadableCiphertext,
            Err(_) => CryptoError::MalformedCiphertext,
        })
}

/// A value kept encrypted at rest as its readers see it (`DatabaseService.decrypt`): our
/// ciphertext decrypted, with `previous_secret` too while one is set, and anything else as it is
/// (it was stored before its column was kept encrypted). Legacy `HashedString` JSON envelopes
/// stored before write-path unwrapping are unwrapped first. `None` for a ciphertext neither reads.
pub fn read_stored_value(
    stored: &str,
    current_secret: &str,
    previous_secret: Option<&str>,
) -> Option<String> {
    try_read_stored_value(stored, current_secret, previous_secret).ok()
}

// ============================================================================
// 2. Password Hashing & Legacy HashedString Parity (PasswordHash.ts / HashedString.ts)
// ============================================================================

/// Parsed scrypt parameters and hex-encoded derived key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedScryptHash {
    /// Cost parameter `N` (power of two in `2..=2^20`).
    pub n: u32,
    /// Block size `r` (`1..=32`).
    pub r: u32,
    /// Parallelism `p` (`1..=16`).
    pub p: u32,
    /// Hex-encoded 32-byte derived key.
    pub derived_key: String,
}

/// Generates a random 64-lowercase-hex-char password salt (`crypto.randomBytes(32).toString("hex")`).
pub fn generate_password_salt() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Parses `scrypt$N=...,r=...,p=...$<hex>` with exact sanity bounds from `PasswordHash.parse`.
pub fn parse_scrypt_hash(stored: &str) -> Option<ParsedScryptHash> {
    let mut parts = stored.split('$');
    let scheme = parts.next()?;
    let params_str = parts.next()?;
    let derived_key = parts.next()?;
    if scheme != "scrypt" || derived_key.is_empty() || parts.next().is_some() {
        return None;
    }
    let mut kv = params_str.split(',');
    let n_str = kv.next()?.strip_prefix("N=")?;
    let r_str = kv.next()?.strip_prefix("r=")?;
    let p_str = kv.next()?.strip_prefix("p=")?;
    if kv.next().is_some() {
        return None;
    }
    let n: u32 = n_str.parse().ok()?;
    let r: u32 = r_str.parse().ok()?;
    let p: u32 = p_str.parse().ok()?;
    if n <= 1 || n > 1_048_576 || (n & (n - 1)) != 0 || r == 0 || r > 32 || p == 0 || p > 16 {
        return None;
    }
    Some(ParsedScryptHash {
        n,
        r,
        p,
        derived_key: derived_key.to_string(),
    })
}

fn map_password_input_err<E: std::fmt::Display>(err: E) -> CryptoError {
    CryptoError::InvalidPasswordInput(err.to_string())
}

fn derive_scrypt_hex(
    plain: &str,
    salt: &str,
    secret: &str,
    n: u32,
    r: u32,
    p: u32,
) -> Result<String, CryptoError> {
    let peppered = hmac_sha256_bytes(secret.as_bytes(), plain.as_bytes());

    let log_n = n.trailing_zeros() as u8;
    let params = ScryptParams::new(log_n, r, p, 32).map_err(map_password_input_err)?;
    let mut output = [0u8; 32];
    scrypt(&peppered, salt.as_bytes(), &params, &mut output).map_err(map_password_input_err)?;
    Ok(hex::encode(output))
}

/// Hashes a password using OneUptime's current scrypt + HMAC-SHA256 pepper format:
/// `scrypt$N=16384,r=8,p=1$<64 hex chars>`.
pub fn hash_password(plain: &str, salt: &str, secret: &str) -> Result<String, CryptoError> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    if salt.is_empty() {
        return Err(CryptoError::InvalidPasswordInput(
            "salt is required".to_string(),
        ));
    }
    let derived = derive_scrypt_hex(
        plain,
        salt,
        secret,
        SCRYPT_DEFAULT_N,
        SCRYPT_DEFAULT_R,
        SCRYPT_DEFAULT_P,
    )?;
    Ok(format!(
        "scrypt$N={SCRYPT_DEFAULT_N},r={SCRYPT_DEFAULT_R},p={SCRYPT_DEFAULT_P}${derived}"
    ))
}

/// Returns `true` if `stored_value` is not using the current default scrypt parameters.
pub fn password_needs_upgrade(stored_value: &str) -> bool {
    !stored_value.starts_with("scrypt$N=16384,r=8,p=1$")
}

/// Legacy salted SHA-256 (`HashedString.hashValue` with salt: `SHA256("v2:<salt>:<secret>:<val>")`).
pub fn legacy_hash_v2(plain: &str, secret: &str, salt: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    let material = format!("v2:{salt}:{secret}:{plain}");
    hex::encode(Sha256::digest(material.as_bytes()))
}

/// Legacy bare SHA-256 (`HashedString.hashValue` without salt: `SHA256("<secret><val>")`).
pub fn legacy_hash_bare(plain: &str, secret: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    let material = format!("{secret}{plain}");
    hex::encode(Sha256::digest(material.as_bytes()))
}

/// Verifies a password against a stored scrypt OR legacy v2/bare SHA-256 hash
/// (matching `PasswordHash.verifyWith`).
pub fn verify_password(
    plain: &str,
    stored: &str,
    salt: Option<&str>,
    secret: &str,
) -> Result<bool, CryptoError> {
    if plain.is_empty() || stored.is_empty() {
        return Ok(false);
    }
    if let Some(parsed) = parse_scrypt_hash(stored) {
        let s = salt.filter(|v| !v.is_empty()).ok_or_else(|| {
            CryptoError::InvalidPasswordInput(
                "Cannot verify a salted password hash without its salt.".to_string(),
            )
        })?;
        let derived = derive_scrypt_hex(plain, s, secret, parsed.n, parsed.r, parsed.p)?;
        return Ok(timing_safe_equal(&derived, &parsed.derived_key));
    }

    if let Some(s) = salt.filter(|v| !v.is_empty()) {
        if timing_safe_equal(&legacy_hash_v2(plain, secret, s), stored) {
            return Ok(true);
        }
    }
    Ok(timing_safe_equal(&legacy_hash_bare(plain, secret), stored))
}

// ============================================================================
// 3. Constant-Time Comparison, TokenSigningKey & InlineImageAccessTokenSync
// ============================================================================

/// Constant-time equality comparison on arbitrary byte slices (exact length + byte compare).
pub fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// Constant-time verification of a hex-encoded 32-byte digest (trimmed, case-insensitive hex).
pub fn constant_time_eq_hex_digest(presented_hex: &str, expected: &[u8; 32]) -> bool {
    let Ok(presented) = hex::decode(presented_hex.trim()) else {
        return false;
    };
    constant_time_eq_bytes(&presented, expected)
}

/// Fixed-length SHA-256 constant-time string comparison matching `SecretKeyComparison.timingSafeEqual`.
pub fn timing_safe_equal(presented: &str, expected: &str) -> bool {
    let a = Sha256::digest(presented.as_bytes());
    let b = Sha256::digest(expected.as_bytes());
    bool::from(a.ct_eq(&b))
}

/// Checks if `ENCRYPTION_SECRET` is unset, blank, or a shipped placeholder
/// (exact parity with `IsEncryptionSecretInsecure` in `EnvironmentConfig.ts`).
pub fn is_encryption_secret_insecure(secret: Option<&str>) -> bool {
    match secret {
        None => true,
        Some(raw) => {
            let trimmed = raw.trim();
            trimmed.is_empty()
                || trimmed == "secret"
                || trimmed == "please-change-this-to-random-value"
                || trimmed.starts_with("please-change-this")
        }
    }
}

/// Derives a 32-byte purpose-bound key `HMAC-SHA256(key = signing_key, message = label)`
/// (exact parity with `TokenSigningKey.deriveKey`).
pub fn derive_purpose_key(signing_key: &str, label: &str) -> [u8; 32] {
    hmac_sha256_bytes(signing_key.as_bytes(), label.as_bytes())
}

/// Signs a JSON payload as a compact HS256 JWT matching `JsonWebTokenKeys.ts`.
pub fn sign_hs256_jwt<T: Serialize>(claims: &T, signing_key: &str) -> Result<String, CryptoError> {
    let header_b64 = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let payload_bytes =
        serde_json::to_vec(claims).map_err(|e| CryptoError::InvalidJwt(e.to_string()))?;
    let payload_b64 = URL_SAFE_NO_PAD.encode(payload_bytes);
    let signing_input = format!("{header_b64}.{payload_b64}");
    let sig = derive_purpose_key(signing_key, &signing_input);
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig);
    Ok(format!("{signing_input}.{sig_b64}"))
}

/// Verifies an HS256 JWT signature in constant time and decodes its JSON claims.
pub fn verify_hs256_jwt<T: for<'de> Deserialize<'de>>(
    token: &str,
    signing_key: &str,
) -> Result<T, CryptoError> {
    let mut parts = token.split('.');
    let header_b64 = parts.next().unwrap_or("");
    let payload_b64 = parts
        .next()
        .ok_or_else(|| CryptoError::InvalidJwt("missing payload".to_string()))?;
    let sig_b64 = parts
        .next()
        .ok_or_else(|| CryptoError::InvalidJwt("missing signature".to_string()))?;
    if parts.next().is_some() {
        return Err(CryptoError::InvalidJwt("too many segments".to_string()));
    }
    let header_bytes = URL_SAFE_NO_PAD
        .decode(header_b64)
        .map_err(|_| CryptoError::InvalidJwt("invalid header encoding".to_string()))?;
    let header_val: serde_json::Value = serde_json::from_slice(&header_bytes)
        .map_err(|_| CryptoError::InvalidJwt("invalid header JSON".to_string()))?;
    if header_val.get("alg").and_then(serde_json::Value::as_str) != Some("HS256") {
        return Err(CryptoError::InvalidJwt("unsupported JWT alg".to_string()));
    }
    let signing_input = format!("{header_b64}.{payload_b64}");
    let expected_sig = derive_purpose_key(signing_key, &signing_input);
    let presented_sig = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| CryptoError::InvalidJwt("invalid signature encoding".to_string()))?;
    if presented_sig.len() != expected_sig.len() || !bool::from(presented_sig.ct_eq(&expected_sig))
    {
        return Err(CryptoError::InvalidJwt("signature mismatch".to_string()));
    }
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| CryptoError::InvalidJwt("invalid payload encoding".to_string()))?;
    serde_json::from_slice(&payload_bytes)
        .map_err(|e| CryptoError::InvalidJwt(format!("invalid payload JSON: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// Standard base64 RFC 2104 HMAC-SHA256 of `data` keyed by `key`.
    fn hmac_sha256_base64(key: &[u8], data: &[u8]) -> String {
        STANDARD.encode(hmac_sha256_bytes(key, data))
    }

    /// Generates a 64-lowercase-hex-char CSPRNG image access token matching `FileService.ts`.
    fn generate_inline_image_access_token() -> String {
        generate_password_salt()
    }

    const GOLDEN_CRYPTO_JSON: &str = include_str!("../fixtures/golden_crypto.json");

    #[test]
    fn a_stored_value_is_read_whether_it_is_ours_or_as_written() {
        let stored = encrypt("https://hooks.example.com/secret", "now");
        let read = Some("https://hooks.example.com/secret".to_string());
        assert_eq!(read_stored_value(&stored, "now", None), read);
        assert_eq!(read_stored_value(&stored, "next", Some("now")), read);
        assert_eq!(read_stored_value(&stored, "next", None), None);
        assert_eq!(read_stored_value(&stored, "", None), None);
        assert_eq!(
            read_stored_value("https://hooks.example.com/secret", "now", None),
            read
        );
        assert_eq!(read_stored_value("", "now", None), Some(String::new()));
        assert_eq!(
            try_read_stored_value(&stored, "now", None),
            Ok("https://hooks.example.com/secret".to_string())
        );
        assert_eq!(
            try_read_stored_value(&stored, "next", Some("now")),
            Ok("https://hooks.example.com/secret".to_string())
        );
        assert_eq!(
            try_read_stored_value(&stored, "", None),
            Err(CryptoError::MissingSecret)
        );
        assert_eq!(
            try_read_stored_value(&stored, "next", None),
            Err(CryptoError::UnreadableCiphertext)
        );
        let empty_decrypt_wrong_key = encrypt_with_salt("hello", "key-a", b"saltsalt");
        assert_eq!(
            try_read_stored_value(&empty_decrypt_wrong_key, "key-b", None),
            Err(CryptoError::UnreadableCiphertext)
        );
        assert_eq!(
            try_read_stored_value(&format!("{ENCRYPTED_VALUE_PREFIX}\u{1}"), "now", None),
            Err(CryptoError::MalformedCiphertext)
        );
        assert_eq!(
            try_read_stored_value("plain text", "", None),
            Ok("plain text".to_string())
        );
    }

    #[test]
    fn a_value_of_another_secret_is_never_read_as_a_few_random_letters() {
        let mut read_leniently = 0;
        for salt in 0..2_000_u64 {
            let stored = encrypt_with_salt("a-passphrase", "lost", &salt.to_be_bytes());
            for previous in [None, Some("before")] {
                assert_eq!(
                    try_read_stored_value(&stored, "now", previous),
                    Err(CryptoError::UnreadableCiphertext),
                    "{stored}"
                );
            }
            read_leniently += usize::from(decrypt(&stored, "now").is_ok_and(|t| !t.is_empty()));
        }
        // What crypto-js makes of them: some do read as letters that nobody wrote.
        assert_ne!(read_leniently, 0);
    }

    #[test]
    fn a_stored_value_is_read_without_its_base64_padding_but_not_without_a_part_of_it() {
        let three_blocks = "a key that takes three blocks of sixteen";
        for (text, padding) in [("a-key", "="), (three_blocks, "==")] {
            let stored = encrypt(text, "now");
            let unpadded = stored.trim_end_matches('=');
            assert_eq!(format!("{unpadded}{padding}"), stored);
            for (current, previous) in [("now", None), ("now", Some("old")), ("next", Some("now"))]
            {
                assert_eq!(
                    try_read_stored_value(unpadded, current, previous),
                    Ok(text.to_string())
                );
            }
        }
        // Its column was too short for it, say: the text without its end is not the secret.
        let stored = encrypt(three_blocks, "now");
        for kept in [84, 64, 44, 28] {
            assert_eq!(
                try_read_stored_value(&stored[..kept], "now", None),
                Err(CryptoError::UnreadableCiphertext),
                "{kept} letters"
            );
        }
    }

    #[test]
    fn read_stored_value_unwraps_legacy_hashed_string_envelopes() {
        let ct_cur = encrypt_with_salt("api-token-cur", "now", b"a-salt-2");
        let ct_prev = encrypt_with_salt("api-token-prev", "old", b"a-salt-3");
        let env_cur = json!({ "_type": "HashedString", "value": ct_cur }).to_string();
        let env_prev = json!({ "_type": "HashedString", "value": ct_prev }).to_string();
        let env_plain =
            json!({ "_type": "HashedString", "value": "plain-webhook-secret" }).to_string();
        let regular_json = json!({ "apiKey": "plain-json-secret" }).to_string();

        assert_eq!(
            read_stored_value(&env_cur, "now", None).as_deref(),
            Some("api-token-cur")
        );
        assert_eq!(
            read_stored_value(&env_prev, "now", Some("old")).as_deref(),
            Some("api-token-prev")
        );
        assert_eq!(read_stored_value(&env_prev, "now", None), None);
        assert_eq!(read_stored_value(&env_cur, "", None), None);
        assert_eq!(
            read_stored_value(&env_plain, "now", None).as_deref(),
            Some("plain-webhook-secret")
        );
        assert_eq!(
            read_stored_value(&regular_json, "now", None).as_deref(),
            Some(regular_json.as_str())
        );
    }

    #[test]
    fn golden_node_crypto_fixtures_match_byte_for_byte() -> Result<(), Box<dyn std::error::Error>> {
        let golden: Value = serde_json::from_str(GOLDEN_CRYPTO_JSON)?;
        let current = golden["secretCurrent"].as_str().ok_or("missing current")?;
        let previous = golden["secretPrevious"]
            .as_str()
            .ok_or("missing previous")?;

        // 1. AES-256-CBC decryption of Node ciphertexts (both current and rotated previous secret)
        let aes_cases = golden["aes"].as_array().ok_or("missing aes")?;
        for case in aes_cases {
            let pt = case["plaintext"].as_str().ok_or("pt")?;
            let ct_cur = case["ciphertextCurrent"].as_str().ok_or("ct_cur")?;
            let ct_prev = case["ciphertextPrevious"].as_str().ok_or("ct_prev")?;

            assert_eq!(decrypt(ct_cur, current)?, pt);
            assert_eq!(decrypt_with_rotation(ct_cur, current, Some(previous))?, pt);
            assert_eq!(decrypt_with_rotation(ct_prev, current, Some(previous))?, pt);
            if !pt.is_empty() {
                assert!(ct_cur.starts_with(ENCRYPTED_VALUE_PREFIX));
                let rust_ct = encrypt(pt, current);
                assert!(rust_ct.starts_with(ENCRYPTED_VALUE_PREFIX));
                assert_eq!(decrypt(&rust_ct, current)?, pt);
            } else {
                assert_eq!(encrypt("", current), "");
                assert_eq!(encrypt_with_salt("", current, &[1; 8]), "");
            }
        }

        // 2. PasswordHash scrypt & legacy SHA-256 verification against Node hashes
        let pw = &golden["password"];
        let plain = pw["plaintext"].as_str().ok_or("pw plain")?;
        let salt = pw["salt"].as_str().ok_or("pw salt")?;
        let scrypt_cur = pw["scryptHashCurrent"].as_str().ok_or("scrypt cur")?;
        let legacy_v2 = pw["legacyV2Hash"].as_str().ok_or("v2")?;
        let legacy_bare = pw["legacyBareHash"].as_str().ok_or("bare")?;

        assert!(verify_password(plain, scrypt_cur, Some(salt), current)?);
        assert!(!verify_password("wrong", scrypt_cur, Some(salt), current)?);
        assert!(!password_needs_upgrade(scrypt_cur));
        assert!(password_needs_upgrade(legacy_v2));

        // Rust produces the exact same deterministic scrypt hash as Node for the same salt & secret
        let rust_scrypt = hash_password(plain, salt, current)?;
        assert_eq!(rust_scrypt, scrypt_cur);

        // Hashed with the secret before this one, it is verified with that one alone.
        let previous_scrypt = hash_password(plain, salt, previous)?;
        assert!(verify_password(
            plain,
            &previous_scrypt,
            Some(salt),
            previous
        )?);
        assert!(!verify_password(
            plain,
            &previous_scrypt,
            Some(salt),
            current
        )?);

        // Legacy SHA-256 parity
        assert_eq!(legacy_hash_v2(plain, current, salt), legacy_v2);
        assert_eq!(legacy_hash_bare(plain, current), legacy_bare);
        assert!(verify_password(plain, legacy_v2, Some(salt), current)?);
        assert!(verify_password(plain, legacy_bare, Some(salt), current)?);
        assert!(verify_password(plain, legacy_bare, None, current)?);

        // 3. TokenSigningKey.deriveKey parity
        let label = golden["tokenSigning"]["label"].as_str().ok_or("label")?;
        let expected_hex = golden["tokenSigning"]["derivedKeyHex"]
            .as_str()
            .ok_or("hex")?;
        assert_eq!(
            hex::encode(derive_purpose_key(current, label)),
            expected_hex
        );

        Ok(())
    }

    #[test]
    fn aes_edge_cases_and_error_handling() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(decrypt_strict("", "k"), None);
        assert_eq!(decrypt_strict("abc", "k"), None);
        assert_eq!(
            decrypt_strict(&STANDARD.encode(b"NotSalt!123456781234567890123456"), "k"),
            None
        );
        assert!(matches!(
            decrypt(&STANDARD.encode(b"NotSalt!"), "k"),
            Err(CryptoError::MalformedCiphertext)
        ));

        // Header + salt with no ciphertext -> ""
        let header_only = STANDARD.encode(b"Salted__12345678");
        assert_eq!(decrypt(&header_only, "k")?, "");

        // Lenient base64 path (valid Salted__ header with unaligned ciphertext block)
        let mut raw_short = Vec::from(&b"Salted__12345678"[..]);
        raw_short.extend_from_slice(&[1, 2, 3]);
        let short_b64 = format!("{}!", STANDARD.encode(&raw_short).trim_end_matches('='));
        assert_eq!(decrypt(&short_b64, "k")?, "");

        // Lenient decrypt on valid ciphertext whose trailing '=' padding was stripped
        let stripped = encrypt("lenient-ok", "k").trim_end_matches('=').to_string();
        assert_eq!(decrypt(&stripped, "k")?, "lenient-ok");

        // Lenient decrypt with the wrong key reads "" as crypto-js does (oversized pad byte)
        let valid_other = encrypt_with_salt("hello", "key-a", b"saltsalt");
        assert_eq!(decrypt_strict(&valid_other, "key-b"), None);
        assert_eq!(decrypt(&valid_other, "key-b")?, "");
        let mut big_pad_raw = Vec::from(&b"Salted__12345678"[..]);
        big_pad_raw.extend_from_slice(&[0u8; 16]);
        assert_eq!(decrypt(&STANDARD.encode(&big_pad_raw), "k")?, "");

        // Non-plausible control char text falls back gracefully
        assert!(is_plausible_text("hello\tworld\r\n"));
        assert!(!is_plausible_text("bad\x00byte"));
        let ctrl_ct = encrypt("ok\x01ctrl", "cur");
        assert_eq!(
            decrypt_with_rotation(&ctrl_ct, "cur", Some("prev"))?,
            "ok\x01ctrl"
        );
        // Unparseable ciphertext falls through rotation to lenient decrypt error
        assert!(decrypt_with_rotation("not-valid-cipher", "cur", Some("prev")).is_err());
        assert_eq!(decrypt_with_rotation("", "cur", Some("prev"))?, "");

        Ok(())
    }

    #[test]
    fn password_parser_edge_cases_jwt_and_inline_tokens() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(hash_password("", "salt", "sec")?, "");
        assert!(hash_password("pw", "", "sec").is_err());
        assert_eq!(legacy_hash_v2("", "sec", "salt"), "");
        assert_eq!(legacy_hash_bare("", "sec"), "");
        assert!(!verify_password("", "stored", None, "sec")?);
        assert!(!verify_password("pw", "", None, "sec")?);
        assert!(verify_password("pw", "scrypt$N=16384,r=8,p=1$abcd", None, "sec").is_err());

        // parse_scrypt_hash invalid formats & bounds
        assert!(parse_scrypt_hash("bcrypt$N=16384,r=8,p=1$aa").is_none());
        assert!(parse_scrypt_hash("scrypt$N=16384,r=8,p=1$aa$extra").is_none());
        assert!(parse_scrypt_hash("scrypt$N=16384,r=8,p=1,x=1$aa").is_none());
        assert!(parse_scrypt_hash("scrypt$N=3,r=8,p=1$aa").is_none()); // non power-of-2
        assert!(parse_scrypt_hash("scrypt$N=16384,r=0,p=1$aa").is_none());

        // Shipped secret detection
        assert!(is_encryption_secret_insecure(None));
        assert!(is_encryption_secret_insecure(Some("   ")));
        assert!(is_encryption_secret_insecure(Some("secret")));
        assert!(is_encryption_secret_insecure(Some(
            "please-change-this-to-random-value"
        )));
        assert!(is_encryption_secret_insecure(Some(
            "please-change-this-abc"
        )));
        assert!(!is_encryption_secret_insecure(Some(
            "real-random-secret-999"
        )));

        // HS256 JWT round-trip and error cases
        let claims = json!({ "userId": "u-1", "isMasterAdmin": true });
        let jwt = sign_hs256_jwt(&claims, "jwt-secret")?;
        let decoded: Value = verify_hs256_jwt(&jwt, "jwt-secret")?;
        assert_eq!(decoded, claims);
        assert!(verify_hs256_jwt::<Value>(&jwt, "wrong-secret").is_err());
        assert!(verify_hs256_jwt::<Value>("only.two", "jwt-secret").is_err());
        assert!(verify_hs256_jwt::<Value>("a.b.c.d", "jwt-secret").is_err());
        let none_hdr = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
        assert!(verify_hs256_jwt::<Value>(&format!("{none_hdr}.e30.sig"), "k").is_err());
        assert!(verify_hs256_jwt::<Value>("!!!.e30.sig", "k").is_err());
        let bad_json_hdr = URL_SAFE_NO_PAD.encode(b"{bad");
        assert!(verify_hs256_jwt::<Value>(&format!("{bad_json_hdr}.e30.sig"), "k").is_err());
        let hs_hdr = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256"}"#);
        assert!(verify_hs256_jwt::<Value>(&format!("{hs_hdr}.e30.!!!"), "k").is_err());
        // Valid signature over invalid base64 payload & non-JSON payload
        let invalid_b64_in = format!("{hs_hdr}.!!!");
        let invalid_b64_sig = URL_SAFE_NO_PAD.encode(derive_purpose_key("k", &invalid_b64_in));
        assert!(
            verify_hs256_jwt::<Value>(&format!("{invalid_b64_in}.{invalid_b64_sig}"), "k").is_err()
        );
        let bad_payload = URL_SAFE_NO_PAD.encode(b"{not-json");
        let sig_in = format!("{hs_hdr}.{bad_payload}");
        let bad_sig = URL_SAFE_NO_PAD.encode(derive_purpose_key("k", &sig_in));
        assert!(verify_hs256_jwt::<Value>(&format!("{sig_in}.{bad_sig}"), "k").is_err());
        assert!(verify_hs256_jwt::<Value>("onlyone", "k").is_err());
        // Malformed base64 length (len % 4 == 1) & invalid scrypt params
        assert!(decrypt("AAAAA", "secret").is_err());
        assert!(derive_scrypt_hex("pw", "salt", "sec", 2, 0, 1).is_err());

        // A well-formed scrypt hash parses into its parameters; malformed ones do not
        assert_eq!(
            parse_scrypt_hash("scrypt$N=16384,r=8,p=1$deadbeef"),
            Some(ParsedScryptHash {
                n: 16384,
                r: 8,
                p: 1,
                derived_key: "deadbeef".to_string(),
            })
        );
        assert!(parse_scrypt_hash("scrypt$bad").is_none());
        assert!(parse_scrypt_hash("scrypt$N=16384,r=8$deadbeef").is_none());
        assert!(parse_scrypt_hash("scrypt$N=x,r=8,p=1$deadbeef").is_none());
        assert!(parse_scrypt_hash("scrypt$N=16384,r=x,p=1$deadbeef").is_none());
        assert!(parse_scrypt_hash("scrypt$N=16384,r=8,p=x$deadbeef").is_none());

        // Inline image access token generation
        let tok = generate_inline_image_access_token();
        assert_eq!(tok.len(), 64);
        assert!(tok.bytes().all(|b| b.is_ascii_hexdigit()));

        // Exercise decrypt_with_rotation when current_strict fails plausibility and prev misses,
        // HMAC with >64-byte key, and JWT serialization error
        let ctrl_ct = encrypt("bad\x01ctrl", "cur-sec");
        assert_eq!(
            decrypt_with_rotation(&ctrl_ct, "cur-sec", Some("unrelated-prev"))?,
            "bad\x01ctrl"
        );
        let long_key = "k".repeat(80);
        assert_eq!(derive_purpose_key(&long_key, "lbl").len(), 32);

        struct FailingSerialize;
        impl Serialize for FailingSerialize {
            fn serialize<S: serde::Serializer>(&self, _s: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("cannot serialize"))
            }
        }
        assert!(sign_hs256_jwt(&FailingSerialize, "jwt-secret").is_err());

        Ok(())
    }

    /// A one-block value both keys read strictly, neither as text: the current key reads
    /// "\u{1}00000003005899" (what it wrote), the previous key reads bytes full of control
    /// characters. Found by trying plaintexts "\u{1}<14 digits>" under the salt "OUsalt01"
    /// until the previous key's reading had valid PKCS#7 padding and UTF-8 (about one value
    /// in millions, which is why a wrong key almost never reads a value at all).
    const READ_BY_BOTH_KEYS: &str = "U2FsdGVkX19PVXNhbHQwMZ9YcT+25ljFsYY6jgya1vk=";

    #[test]
    fn rotation_takes_the_current_keys_text_when_neither_key_reads_plausible_text(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let current = decrypt_strict(READ_BY_BOTH_KEYS, "current-secret")
            .ok_or("the current key reads the fixture")?;
        let previous = decrypt_strict(READ_BY_BOTH_KEYS, "previous-secret")
            .ok_or("the previous key reads the fixture")?;
        assert_eq!(current, "\u{1}00000003005899");
        assert_ne!(previous, current);
        assert!(!is_plausible_text(&current));
        assert!(!is_plausible_text(&previous));

        // KeyOfCiphertext.textOf: with nothing to tell the keys apart, the current key's text.
        assert_eq!(
            decrypt_with_rotation(READ_BY_BOTH_KEYS, "current-secret", Some("previous-secret"))?,
            current
        );
        assert_eq!(
            decrypt_with_rotation(READ_BY_BOTH_KEYS, "previous-secret", Some("current-secret"))?,
            previous
        );
        Ok(())
    }

    #[test]
    fn rotation_without_a_distinct_previous_key_reads_leniently_with_the_current_key(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Stripping the "=" padding makes the value unreadable strictly; crypto-js still reads it.
        let unpadded = encrypt_with_salt("lenient-ok", "k", b"saltsalt")
            .trim_end_matches('=')
            .to_string();
        assert_eq!(decrypt_strict(&unpadded, "k"), None);

        // Encryption.getPreviousSecret: unset, empty, or ENCRYPTION_SECRET itself is no previous key.
        for previous in [None, Some(""), Some("k")] {
            assert_eq!(
                decrypt_with_rotation(&unpadded, "k", previous)?,
                "lenient-ok"
            );
        }
        Ok(())
    }

    #[test]
    fn sha256_and_hmac_sha256_match_nist_and_rfc4231_vectors() {
        // NIST FIPS 180-4 SHA-256 test vectors
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_base64url(b"abc"),
            "ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0"
        );
        // RFC 1321 MD5 test vector
        assert_eq!(md5_base64(b"abc"), "kAFQmDzST7DWlj99KOF/cg==");

        // RFC 4231 Test Case 1: 20-byte 0x0b key, "Hi There"
        let key1 = [0x0bu8; 20];
        let expected1 = "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7";
        assert_eq!(hmac_sha256_hex(&key1, b"Hi There"), expected1);
        assert_eq!(
            hmac_sha256_base64(&key1, b"Hi There"),
            "sDRMYdjbOFNcqK/OrwvxK4gdwgDJgz2nJuk3bC4yz/c="
        );
        assert_eq!(
            hmac_sha256_base64url(&key1, b"Hi There"),
            "sDRMYdjbOFNcqK_OrwvxK4gdwgDJgz2nJuk3bC4yz_c"
        );

        // RFC 4231 Test Case 2: key = "Jefe", data = "what do ya want for nothing?"
        assert_eq!(
            hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );

        // RFC 4231 Test Case 6: 131-byte 0xaa key (> 64-byte SHA-256 block size)
        let key6 = [0xaau8; 131];
        assert_eq!(
            hmac_sha256_hex(
                &key6,
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            ),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );

        // Constant-time comparisons
        let digest = hmac_sha256_bytes(&key1, b"Hi There");
        assert!(constant_time_eq_bytes(&digest, &digest));
        assert!(!constant_time_eq_bytes(&digest, &[0u8; 32]));
        assert!(!constant_time_eq_bytes(&digest, &digest[..31]));
        assert!(constant_time_eq_hex_digest(expected1, &digest));
        assert!(constant_time_eq_hex_digest(
            &format!("  {}  ", expected1.to_uppercase()),
            &digest
        ));
        assert!(!constant_time_eq_hex_digest("not-hex!", &digest));
        assert!(!constant_time_eq_hex_digest("deadbeef", &digest));
        assert!(timing_safe_equal("secret-value", "secret-value"));
        assert!(!timing_safe_equal("secret-value", "secret-valuf"));
        assert!(!timing_safe_equal("short", "much-longer-secret"));
    }

    #[test]
    fn unwrap_hashed_string_envelope_handles_valid_and_invalid_inputs() {
        assert_eq!(unwrap_hashed_string_envelope("plain-secret"), None);
        assert_eq!(unwrap_hashed_string_envelope("{not-json"), None);
        assert_eq!(
            unwrap_hashed_string_envelope(r#"{"_type":"Email","value":"a@b.com"}"#),
            None
        );
        assert_eq!(
            unwrap_hashed_string_envelope(r#"{"_type":"HashedString","value":42}"#),
            None
        );
        assert_eq!(
            unwrap_hashed_string_envelope(r#"{"_type":"HashedString","value":null}"#),
            None
        );
        assert_eq!(
            unwrap_hashed_string_envelope(r#"{"_type":"HashedString","value":""}"#),
            Some(String::new())
        );
        assert_eq!(
            unwrap_hashed_string_envelope(
                r#"{"_type":"HashedString","value":"inner-secret","isHashed":false}"#
            ),
            Some("inner-secret".to_string())
        );
    }
}
