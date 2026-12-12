//! Host cryptographic helpers (`crypto.*`) and RFC 6238 TOTP generation
//! (`oneuptime.getTotpCode`) exposed into the sandbox.

use crate::error::SandboxError;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::Utc;
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use md5::Md5;
use rand::RngCore;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};
use std::fmt::Debug;
use uuid::Uuid;

/// Hard cap on a single `crypto.randomBytes(size)` request (`1,000,000`,
/// `VMRunner`'s `MAX_SANDBOX_RANDOM_BYTES`).
pub const MAX_RANDOM_BYTES: usize = 1_000_000;

/// Longest data or key a hash or HMAC takes, in UTF-16 code units
/// (`10 MiB`, `VMRunner`'s `MAX_SANDBOX_CRYPTO_INPUT_CHARS`).
pub const MAX_CRYPTO_INPUT_CHARS: usize = 10 * 1024 * 1024;

/// Maximum span supported by `crypto.randomInt(min, max)` (`2^48 - 1`, matching Node.js).
pub const MAX_RANDOM_INT_RANGE: u64 = (1u64 << 48) - 1;

/// Supported hash and HMAC algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashAlgorithm {
    /// SHA-256.
    Sha256,
    /// SHA-384.
    Sha384,
    /// SHA-512.
    Sha512,
    /// SHA-1.
    Sha1,
    /// MD5.
    Md5,
}

impl HashAlgorithm {
    /// Parses an algorithm by a name Node's crypto (OpenSSL) knows it by, in
    /// any case: `"sha256"`, `"SHA-256"`, `"sha2-256"`, `"RSA-SHA256"`,
    /// `"sha256WithRSAEncryption"`, `"md5"`, ... (not `"sha_256"`).
    pub fn parse(name: &str) -> Result<Self, SandboxError> {
        match name.to_ascii_lowercase().as_str() {
            "sha256" | "sha-256" | "sha2-256" | "rsa-sha256" | "sha256withrsaencryption" => {
                Ok(Self::Sha256)
            }
            "sha384" | "sha-384" | "sha2-384" | "rsa-sha384" | "sha384withrsaencryption" => {
                Ok(Self::Sha384)
            }
            "sha512" | "sha-512" | "sha2-512" | "rsa-sha512" | "sha512withrsaencryption" => {
                Ok(Self::Sha512)
            }
            "sha1" | "sha-1" | "rsa-sha1" | "ssl3-sha1" | "sha1withrsaencryption" => Ok(Self::Sha1),
            "md5" | "rsa-md5" | "ssl3-md5" | "md5withrsaencryption" => Ok(Self::Md5),
            _ => Err(SandboxError::RuntimeError(format!(
                "Unsupported crypto algorithm: {name}"
            ))),
        }
    }
}

/// Supported digest encodings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigestEncoding {
    /// Lowercase hexadecimal string.
    Hex,
    /// Standard Base64 string.
    Base64,
    /// URL-safe unpadded Base64 string.
    Base64Url,
}

impl DigestEncoding {
    /// Parses a digest output encoding name.
    pub fn parse(name: &str) -> Result<Self, SandboxError> {
        match name.trim().to_ascii_lowercase().as_str() {
            "hex" => Ok(Self::Hex),
            "base64" => Ok(Self::Base64),
            "base64url" => Ok(Self::Base64Url),
            _ => Err(SandboxError::RuntimeError(format!(
                "Unsupported digest encoding: {name}"
            ))),
        }
    }

    /// Encodes raw digest bytes into the selected representation.
    pub fn encode(self, bytes: &[u8]) -> String {
        match self {
            Self::Hex => hex::encode(bytes),
            Self::Base64 => STANDARD.encode(bytes),
            Self::Base64Url => URL_SAFE_NO_PAD.encode(bytes),
        }
    }
}

/// Computes a raw digest of `data` using `algorithm`.
pub fn compute_hash_bytes(algorithm: HashAlgorithm, data: &[u8]) -> Vec<u8> {
    match algorithm {
        HashAlgorithm::Sha256 => Sha256::digest(data).to_vec(),
        HashAlgorithm::Sha384 => Sha384::digest(data).to_vec(),
        HashAlgorithm::Sha512 => Sha512::digest(data).to_vec(),
        HashAlgorithm::Sha1 => Sha1::digest(data).to_vec(),
        HashAlgorithm::Md5 => Md5::digest(data).to_vec(),
    }
}

/// Computes an encoded hash digest of `data`.
pub fn compute_hash(algorithm: HashAlgorithm, data: &[u8], encoding: DigestEncoding) -> String {
    encoding.encode(&compute_hash_bytes(algorithm, data))
}

macro_rules! run_hmac {
    ($alg:ty, $key:expr, $data:expr) => {{
        let mut mac = Hmac::<$alg>::new_from_slice($key).map_err(hmac_key_refused)?;
        mac.update($data);
        Ok(mac.finalize().into_bytes().to_vec())
    }};
}

/// The error for a key HMAC refuses. HMAC takes keys of any length, so the
/// `hmac` crate never does; its API can, though.
fn hmac_key_refused(error: hmac::digest::InvalidLength) -> SandboxError {
    SandboxError::RuntimeError(format!("HMAC initialization failed: {error}"))
}

/// Computes raw HMAC bytes for `algorithm`, `key`, and `data`.
pub fn compute_hmac_bytes(
    algorithm: HashAlgorithm,
    key: &[u8],
    data: &[u8],
) -> Result<Vec<u8>, SandboxError> {
    match algorithm {
        HashAlgorithm::Sha256 => run_hmac!(Sha256, key, data),
        HashAlgorithm::Sha384 => run_hmac!(Sha384, key, data),
        HashAlgorithm::Sha512 => run_hmac!(Sha512, key, data),
        HashAlgorithm::Sha1 => run_hmac!(Sha1, key, data),
        HashAlgorithm::Md5 => run_hmac!(Md5, key, data),
    }
}

/// Computes an encoded HMAC digest.
pub fn compute_hmac(
    algorithm: HashAlgorithm,
    key: &[u8],
    data: &[u8],
    encoding: DigestEncoding,
) -> Result<String, SandboxError> {
    Ok(encoding.encode(&compute_hmac_bytes(algorithm, key, data)?))
}

/// Generates `size` CSPRNG bytes, enforcing `size <= MAX_RANDOM_BYTES`.
pub fn random_bytes(size: usize) -> Result<Vec<u8>, SandboxError> {
    if size > MAX_RANDOM_BYTES {
        return Err(random_bytes_size_error());
    }
    let mut buf = vec![0u8; size];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    Ok(buf)
}

/// What `crypto.randomBytes(size)` fails with unless `size` is an integer
/// from 0 to `MAX_RANDOM_BYTES` (`VMRunner`'s message).
pub fn random_bytes_size_error() -> SandboxError {
    SandboxError::RuntimeError(format!(
        "crypto.randomBytes size must be an integer between 0 and {MAX_RANDOM_BYTES}."
    ))
}

/// Generates a random RFC 4122 UUIDv4 string.
pub fn random_uuid() -> String {
    Uuid::new_v4().to_string()
}

/// An integer as Node's ERR_OUT_OF_RANGE quotes the value it received:
/// beyond 2^32 either way, with `_` between groups of three digits.
fn node_received(value: i128) -> String {
    let digits = value.unsigned_abs().to_string();
    if value.unsigned_abs() <= 1 << 32 {
        return value.to_string();
    }
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push('_');
        }
        grouped.push(digit);
    }
    if value < 0 {
        grouped.insert(0, '-');
    }
    grouped
}

/// Generates a cryptographically strong uniform integer in `[min, max)`.
pub fn random_int(min: i64, max: i64) -> Result<i64, SandboxError> {
    // Node's messages (ERR_OUT_OF_RANGE). VMRunner always passes both bounds,
    // so the range is always called "max - min".
    if min >= max {
        return Err(SandboxError::RuntimeError(format!(
            "The value of \"max\" is out of range. It must be greater than the value of \"min\" ({min}). Received {}",
            node_received(i128::from(max))
        )));
    }
    let span = max.abs_diff(min);
    if span > MAX_RANDOM_INT_RANGE {
        return Err(SandboxError::RuntimeError(format!(
            "The value of \"max - min\" is out of range. It must be <= {MAX_RANDOM_INT_RANGE}. Received {}",
            node_received(i128::from(span))
        )));
    }

    // Unbiased rejection sampling over u64.
    let limit = u64::MAX - (u64::MAX % span);
    let mut buf = [0u8; 8];
    loop {
        rand::rngs::OsRng.fill_bytes(&mut buf);
        let candidate = u64::from_le_bytes(buf);
        if candidate < limit {
            // `min + offset < max`, so this never wraps.
            return Ok(min.wrapping_add_unsigned(candidate % span));
        }
    }
}

/// Generates an RFC 6238 TOTP code (HMAC-SHA1) from a Base32-encoded secret.
pub fn generate_totp_code(
    secret_base32: &str,
    unix_secs: u64,
    period_secs: u64,
    digits: u32,
) -> Result<String, SandboxError> {
    if period_secs == 0 {
        return Err(SandboxError::RuntimeError(
            "TOTP period must be greater than zero".to_string(),
        ));
    }
    if !(6..=8).contains(&digits) {
        return Err(SandboxError::RuntimeError(
            "TOTP digits must be between 6 and 8".to_string(),
        ));
    }

    let cleaned: String = secret_base32
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '=')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.is_empty() {
        return Err(SandboxError::RuntimeError(
            "TOTP secret cannot be empty".to_string(),
        ));
    }

    let key = BASE32_NOPAD
        .decode(cleaned.as_bytes())
        .map_err(|e| SandboxError::RuntimeError(format!("Invalid Base32 TOTP secret: {e}")))?;

    let counter = unix_secs / period_secs;
    let counter_bytes = counter.to_be_bytes();
    // An HMAC-SHA1 digest is 20 bytes, and the offset at most 15: the
    // indexing below stays in range.
    let digest = compute_hmac_bytes(HashAlgorithm::Sha1, &key, &counter_bytes)?;
    let offset = usize::from(digest[19] & 0x0f);
    let slice = &digest[offset..offset + 4];
    let binary = (u32::from(slice[0] & 0x7f) << 24)
        | (u32::from(slice[1]) << 16)
        | (u32::from(slice[2]) << 8)
        | u32::from(slice[3]);
    let modulo = 10u32.pow(digits);
    let otp = binary % modulo;
    Ok(format!("{otp:0width$}", width = digits as usize))
}

/// Provider interface for `oneuptime.getTotpCode(secretOrName)`.
pub trait TotpProvider: Send + Sync + Debug {
    /// Generates or fetches a TOTP code for the given secret or secret name.
    fn get_code(&self, secret_or_name: &str) -> Result<String, SandboxError>;
}

/// Default RFC 6238 TOTP provider interpreting the argument directly as a Base32 secret
/// (30-second period, 6 digits, current UTC wall-clock time).
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultTotpProvider;

impl TotpProvider for DefaultTotpProvider {
    fn get_code(&self, secret_or_name: &str) -> Result<String, SandboxError> {
        let now_secs = u64::try_from(Utc::now().timestamp().max(0)).unwrap_or(0);
        generate_totp_code(secret_or_name, now_secs, 30, 6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_hmac_key_is_reported_as_a_runtime_error() {
        assert_eq!(
            hmac_key_refused(hmac::digest::InvalidLength),
            SandboxError::RuntimeError("HMAC initialization failed: Invalid Length".to_string())
        );
    }
}
