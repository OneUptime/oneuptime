//! `CredentialGuard`, `MasterAdminTwoFactorRequirement`, TOTP (RFC 6238), and backup codes.

use super::*;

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
    /// Whether the account's password was auto-generated: single sign-on made it, and signs its
    /// person in. False where an emailed link does.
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
pub(super) fn decode_totp_secret(secret_base32: &str) -> Option<Vec<u8>> {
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
pub(super) fn totp_code_at(key: &[u8], counter: u64, algorithm: TotpAlgorithm) -> Option<String> {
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
#[cfg(any(test, feature = "testing"))]
pub fn generate_totp_code(secret_base32: &str, unix_seconds: u64) -> Result<String, AuthError> {
    generate_totp_code_with(secret_base32, unix_seconds, TotpAlgorithm::Sha1)
}

/// Computes the 6-digit RFC 6238 code with `algorithm`.
#[cfg(any(test, feature = "testing"))]
pub fn generate_totp_code_with(
    secret_base32: &str,
    unix_seconds: u64,
    algorithm: TotpAlgorithm,
) -> Result<String, AuthError> {
    decode_totp_secret(secret_base32)
        .and_then(|key| totp_code_at(&key, unix_seconds / 30, algorithm))
        .ok_or_else(|| AuthError::BadData("Invalid TOTP secret.".to_string()))
}

/// The step of 30 seconds whose authenticator code of `secret_base32` is
/// `code`, or `None` for a wrong one, as Node's `TotpAuth.verifyToken` tells
/// them apart: only its digits are read ("123 456" is "123456"), it must have
/// six, and it may be the code of any step within `TOTP_VALIDATION_WINDOW` of
/// now, computed with SHA-1 or SHA-256 (an app given a SHA-256 URI). An empty
/// or unreadable secret has no codes. Each comparison is in constant time.
/// A right code works once: [`crate::authenticator_codes`] says whether it is
/// used already.
pub fn totp_code_step(secret_base32: &str, code: &str, now_unix_seconds: u64) -> Option<u64> {
    let digits: String = code.chars().filter(char::is_ascii_digit).collect();
    if secret_base32.is_empty() || digits.len() != 6 {
        return None;
    }
    let key = decode_totp_secret(secret_base32)?;
    let now_step = now_unix_seconds / 30;
    TOTP_ALGORITHMS.iter().find_map(|&algorithm| {
        (-TOTP_VALIDATION_WINDOW..=TOTP_VALIDATION_WINDOW)
            .filter_map(|delta| now_step.checked_add_signed(delta))
            .find(|&step| {
                totp_code_at(&key, step, algorithm)
                    .is_some_and(|shown| bool::from(shown.as_bytes().ct_eq(digits.as_bytes())))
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

/// How long a refresh token that a renewal replaced still names its session, while the token that
/// replaced it has not been renewed itself: a phone whose answer got lost may try again only the
/// next morning.
pub const REPLACED_REFRESH_TOKEN_HOURS: i32 = 24;

/// The refresh token that a renewal gives for `refresh_token`: always the same one, worked out
/// with the server's secret. So two renewals with one token - of two tabs at the same moment, or
/// of a phone that never got the first answer - are given the same session, and the server keeps
/// nothing for it but the hash of the token that counts.
pub fn successor_of_refresh_token(refresh_token: &str, encryption_secret: &str) -> String {
    let label = format!("refresh-token-successor:{refresh_token}");
    hex::encode(ou_crypto::derive_purpose_key(encryption_secret, &label))
}

/// Generates a CSPRNG opaque token encoded as 64 lowercase hex chars.
pub fn generate_opaque_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}
