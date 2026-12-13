//! Host cryptographic helpers (`crypto.*`) and RFC 6238 TOTP generation
//! (`oneuptime.getTotpCode`) exposed into the sandbox.

use crate::error::SandboxError;
use chrono::Utc;
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use md5::Md5;
use rand::{Rng, RngCore};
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

/// A hash or HMAC in progress: every chunk goes in as it comes, so a run
/// that hashes in parts holds none of them, and the digest is the one the
/// chunks make one after another.
#[derive(Clone)]
pub enum Hasher {
    /// A hash.
    Sha256(Sha256),
    /// A hash.
    Sha384(Sha384),
    /// A hash.
    Sha512(Sha512),
    /// A hash.
    Sha1(Sha1),
    /// A hash.
    Md5(Md5),
    /// An HMAC.
    HmacSha256(Hmac<Sha256>),
    /// An HMAC.
    HmacSha384(Hmac<Sha384>),
    /// An HMAC.
    HmacSha512(Hmac<Sha512>),
    /// An HMAC.
    HmacSha1(Hmac<Sha1>),
    /// An HMAC.
    HmacMd5(Hmac<Md5>),
}

impl Debug for Hasher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Hasher")
    }
}

impl Hasher {
    /// A hash of nothing yet.
    pub fn hash(algorithm: HashAlgorithm) -> Self {
        match algorithm {
            HashAlgorithm::Sha256 => Self::Sha256(Sha256::new()),
            HashAlgorithm::Sha384 => Self::Sha384(Sha384::new()),
            HashAlgorithm::Sha512 => Self::Sha512(Sha512::new()),
            HashAlgorithm::Sha1 => Self::Sha1(Sha1::new()),
            HashAlgorithm::Md5 => Self::Md5(Md5::new()),
        }
    }

    /// An HMAC of nothing yet, keyed with `key`.
    pub fn hmac(algorithm: HashAlgorithm, key: &[u8]) -> Result<Self, SandboxError> {
        Ok(match algorithm {
            HashAlgorithm::Sha256 => {
                Self::HmacSha256(Hmac::new_from_slice(key).map_err(hmac_key_refused)?)
            }
            HashAlgorithm::Sha384 => {
                Self::HmacSha384(Hmac::new_from_slice(key).map_err(hmac_key_refused)?)
            }
            HashAlgorithm::Sha512 => {
                Self::HmacSha512(Hmac::new_from_slice(key).map_err(hmac_key_refused)?)
            }
            HashAlgorithm::Sha1 => {
                Self::HmacSha1(Hmac::new_from_slice(key).map_err(hmac_key_refused)?)
            }
            HashAlgorithm::Md5 => {
                Self::HmacMd5(Hmac::new_from_slice(key).map_err(hmac_key_refused)?)
            }
        })
    }

    /// Takes the next chunk.
    pub fn update(&mut self, data: &[u8]) {
        match self {
            Self::Sha256(hash) => Digest::update(hash, data),
            Self::Sha384(hash) => Digest::update(hash, data),
            Self::Sha512(hash) => Digest::update(hash, data),
            Self::Sha1(hash) => Digest::update(hash, data),
            Self::Md5(hash) => Digest::update(hash, data),
            Self::HmacSha256(mac) => Mac::update(mac, data),
            Self::HmacSha384(mac) => Mac::update(mac, data),
            Self::HmacSha512(mac) => Mac::update(mac, data),
            Self::HmacSha1(mac) => Mac::update(mac, data),
            Self::HmacMd5(mac) => Mac::update(mac, data),
        }
    }

    /// The digest of every chunk taken.
    pub fn finish(self) -> Vec<u8> {
        match self {
            Self::Sha256(hash) => hash.finalize().to_vec(),
            Self::Sha384(hash) => hash.finalize().to_vec(),
            Self::Sha512(hash) => hash.finalize().to_vec(),
            Self::Sha1(hash) => hash.finalize().to_vec(),
            Self::Md5(hash) => hash.finalize().to_vec(),
            Self::HmacSha256(mac) => mac.finalize().into_bytes().to_vec(),
            Self::HmacSha384(mac) => mac.finalize().into_bytes().to_vec(),
            Self::HmacSha512(mac) => mac.finalize().into_bytes().to_vec(),
            Self::HmacSha1(mac) => mac.finalize().into_bytes().to_vec(),
            Self::HmacMd5(mac) => mac.finalize().into_bytes().to_vec(),
        }
    }
}

/// Computes a raw digest of `data` using `algorithm`.
pub fn compute_hash_bytes(algorithm: HashAlgorithm, data: &[u8]) -> Vec<u8> {
    let mut hasher = Hasher::hash(algorithm);
    hasher.update(data);
    hasher.finish()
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
    let mut hasher = Hasher::hmac(algorithm, key)?;
    hasher.update(data);
    Ok(hasher.finish())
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
            "RangeError: The value of \"max\" is out of range. It must be greater than the value of \"min\" ({min}). Received {}",
            node_received(i128::from(max))
        )));
    }
    let span = max.abs_diff(min);
    if span > MAX_RANDOM_INT_RANGE {
        return Err(SandboxError::RuntimeError(format!(
            "RangeError: The value of \"max - min\" is out of range. It must be <= {MAX_RANDOM_INT_RANGE}. Received {}",
            node_received(i128::from(span))
        )));
    }
    // Uniform over the range, from the operating system's generator.
    Ok(rand::rngs::OsRng.gen_range(min..max))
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
    fn a_hasher_is_debugged_without_its_state() -> Result<(), SandboxError> {
        // An HMAC's state is derived from its key: none of it is printed.
        assert_eq!(
            format!("{:?}", Hasher::hash(HashAlgorithm::Sha256)),
            "Hasher"
        );
        assert_eq!(
            format!("{:?}", Hasher::hmac(HashAlgorithm::Sha256, b"secret")?),
            "Hasher"
        );
        Ok(())
    }

    #[test]
    fn a_refused_hmac_key_is_reported_as_a_runtime_error() {
        assert_eq!(
            hmac_key_refused(hmac::digest::InvalidLength),
            SandboxError::RuntimeError("HMAC initialization failed: Invalid Length".to_string())
        );
    }
}
