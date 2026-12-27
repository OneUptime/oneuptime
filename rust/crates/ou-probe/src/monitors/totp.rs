//! RFC 6238 TOTP (SHA1/SHA256/SHA512) one-time code generation, template
//! expansion (`{{monitorSecrets.NAME}}`, `{{timestamp}}`, `{{random}}`), and
//! automatic redaction so generated codes never appear in logs, errors, or results.

use chrono::Utc;
use hmac::digest::KeyInit;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use std::collections::BTreeMap;
use std::future::Future;
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

/// Minimum remaining validity (in milliseconds) required before issuing a TOTP code
/// (`TOTP_MINIMUM_VALIDITY_IN_MS` in `TotpSecret.ts`).
pub const TOTP_MINIMUM_VALIDITY_IN_MS: u64 = 5_000;

/// Maximum number of wait cycles when waiting for a fresh TOTP period (`MAX_WAITS`).
const MAX_TOTP_WAITS: usize = 3;

/// Minimum validity (in ms) a TOTP code must have left when issued: 5 seconds, or
/// one third of the period when that is shorter (`getTotpMinimumValidityInMs`).
pub const fn totp_minimum_validity_ms(period_secs: u64) -> u64 {
    let third = period_secs.saturating_mul(1_000) / 3;
    if third < TOTP_MINIMUM_VALIDITY_IN_MS {
        third
    } else {
        TOTP_MINIMUM_VALIDITY_IN_MS
    }
}

/// How long to wait (in ms) at `at_ms` (Unix epoch ms) before the TOTP code for
/// `period_secs` has at least its minimum validity left (`getTotpWaitInMs`).
pub const fn totp_wait_ms(period_secs: u64, at_ms: u64) -> u64 {
    if period_secs == 0 {
        return 0;
    }
    let period_ms = period_secs.saturating_mul(1_000);
    let remaining_ms = period_ms - (at_ms % period_ms);
    if remaining_ms < totp_minimum_validity_ms(period_secs) {
        remaining_ms
    } else {
        0
    }
}

fn utc_now_ms() -> u64 {
    u64::try_from(Utc::now().timestamp_millis().max(0)).unwrap_or(0)
}

/// Supported HMAC algorithms for RFC 6238 TOTP secrets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TotpAlgorithm {
    /// HMAC-SHA1 (RFC 6238 default).
    #[default]
    Sha1,
    /// HMAC-SHA256.
    Sha256,
    /// HMAC-SHA512.
    Sha512,
}

/// Parameters describing one TOTP monitor secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TotpSecretSpec {
    /// Base32-encoded shared secret (spaces/dashes/padding tolerated).
    pub secret: String,
    /// Hash algorithm (`SHA1`, `SHA256`, or `SHA512`).
    #[serde(default)]
    pub algorithm: TotpAlgorithm,
    /// Number of decimal digits (`6..=8`, default `6`).
    #[serde(default = "default_digits")]
    pub digits: u32,
    /// Time step period in seconds (default `30`, wire key `periodInSeconds`, alias `period`).
    #[serde(
        default = "default_period",
        rename = "periodInSeconds",
        alias = "period"
    )]
    pub period: u64,
}

impl std::fmt::Debug for TotpSecretSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TotpSecretSpec")
            .field("secret", &"[REDACTED]")
            .field("algorithm", &self.algorithm)
            .field("digits", &self.digits)
            .field("period", &self.period)
            .finish()
    }
}

const fn default_digits() -> u32 {
    6
}

const fn default_period() -> u64 {
    30
}

/// Errors produced during TOTP secret decoding or generation.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum TotpError {
    /// Secret string was empty or invalid Base32.
    #[error("invalid Base32 TOTP secret: {0}")]
    InvalidSecret(String),
    /// Invalid digits or period parameter.
    #[error("invalid TOTP parameters: {0}")]
    InvalidParameters(String),
    /// Named TOTP secret was not configured on this monitor step.
    #[error("unknown TOTP secret '{0}'")]
    UnknownSecret(String),
}

/// Generates an RFC 6238 TOTP code for `spec` at `unix_timestamp_secs`.
pub fn generate_totp_code(
    spec: &TotpSecretSpec,
    unix_timestamp_secs: u64,
) -> Result<String, TotpError> {
    if !(6..=8).contains(&spec.digits) {
        return Err(TotpError::InvalidParameters(format!(
            "digits must be between 6 and 8, got {}",
            spec.digits
        )));
    }
    if spec.period == 0 {
        return Err(TotpError::InvalidParameters(
            "period must be greater than 0".to_string(),
        ));
    }

    let cleaned: String = spec
        .secret
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '=')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.is_empty() {
        return Err(TotpError::InvalidSecret("empty secret".to_string()));
    }
    let key = key_bytes(&cleaned).ok_or_else(|| {
        TotpError::InvalidSecret(
            "a key has only the letters A to Z and the digits 2 to 7".to_string(),
        )
    })?;

    let counter_bytes = (unix_timestamp_secs / spec.period).to_be_bytes();
    let digest = match spec.algorithm {
        TotpAlgorithm::Sha1 => hmac_digest::<Hmac<Sha1>>(&key, &counter_bytes),
        TotpAlgorithm::Sha256 => hmac_digest::<Hmac<Sha256>>(&key, &counter_bytes),
        TotpAlgorithm::Sha512 => hmac_digest::<Hmac<Sha512>>(&key, &counter_bytes),
    };

    let modulo = 10u32.pow(spec.digits);
    let code = dynamic_truncate(&digest) % modulo;
    let width = usize::try_from(spec.digits).unwrap_or(6);
    Ok(format!("{code:0width$}"))
}

/// The bytes of a base32 `key`, five bits a character, as authenticator apps read them: bits at
/// its end that fill no byte are dropped.
fn key_bytes(key: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(key.len() * 5 / 8);
    let (mut held, mut bits) = (0_u16, 0);
    for character in key.bytes() {
        let value = match character {
            b'A'..=b'Z' => character - b'A',
            b'2'..=b'7' => character - b'2' + 26,
            _ => return None,
        };
        held = (held << 5) | u16::from(value);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            let [_, byte] = (held >> bits).to_be_bytes();
            bytes.push(byte);
        }
    }
    Some(bytes)
}

/// HMAC of `message` under `key`. HMAC accepts keys of any length, so keying
/// cannot fail and the empty fallback is never produced.
fn hmac_digest<M: Mac + KeyInit>(key: &[u8], message: &[u8]) -> Vec<u8> {
    <M as Mac>::new_from_slice(key)
        .map(|mac| mac.chain_update(message).finalize().into_bytes().to_vec())
        .unwrap_or_default()
}

/// RFC 4226 §5.3 dynamic truncation: the 31-bit big-endian integer starting at
/// the offset named by the low nibble of the digest's last byte. Every supported
/// digest is at least 20 bytes, so the four bytes are always present.
fn dynamic_truncate(digest: &[u8]) -> u32 {
    let offset = digest.last().map_or(0, |b| usize::from(b & 0x0f));
    let word = digest
        .iter()
        .skip(offset)
        .take(4)
        .fold(0u32, |acc, b| (acc << 8) | u32::from(*b));
    word & 0x7fff_ffff
}

/// Stateful TOTP code issuer and redactor for a single monitor check execution.
#[derive(Default, Clone)]
pub struct TotpCodeIssuer {
    secrets: BTreeMap<String, TotpSecretSpec>,
    issued_codes: Vec<String>,
    waited_in_ms: u64,
}

impl std::fmt::Debug for TotpCodeIssuer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TotpCodeIssuer")
            .field("secrets", &self.secrets)
            .field("issued_codes", &"[REDACTED]")
            .field("waited_in_ms", &self.waited_in_ms)
            .finish()
    }
}

impl TotpCodeIssuer {
    /// Creates an issuer populated with `secrets`.
    pub fn new(secrets: BTreeMap<String, TotpSecretSpec>) -> Self {
        Self {
            secrets,
            issued_codes: Vec::new(),
            waited_in_ms: 0,
        }
    }

    /// Returns `true` if any TOTP secrets are configured.
    pub fn has_secrets(&self) -> bool {
        !self.secrets.is_empty()
    }

    /// Returns the configured TOTP secrets by name.
    pub const fn secrets(&self) -> &BTreeMap<String, TotpSecretSpec> {
        &self.secrets
    }

    /// Cumulative milliseconds spent waiting for expiring TOTP periods to roll over
    /// (`TotpCodeIssuer.getWaitedInMs`). Excluded from monitor execution time.
    pub const fn waited_in_ms(&self) -> u64 {
        self.waited_in_ms
    }

    /// Registers additional codes issued outside this process (for example, by the
    /// browser runner via `oneuptime.getTotpCode`) so post-run redaction strips them too.
    pub fn record_issued_codes(&mut self, codes: &[String]) {
        for code in codes {
            if !code.is_empty() && !self.issued_codes.contains(code) {
                self.issued_codes.push(code.clone());
            }
        }
    }

    /// Returns the deduplicated list of configured secret names referenced by
    /// `{{monitorSecrets.NAME}}` placeholders across `inputs`.
    pub fn referenced_secret_names(&self, inputs: &[&str]) -> Vec<String> {
        if !self.has_secrets() {
            return Vec::new();
        }
        let mut names = Vec::new();
        for name in self.secrets.keys() {
            let token = format!("{{{{monitorSecrets.{name}}}}}");
            if inputs.iter().any(|input| input.contains(&token)) {
                names.push(name.clone());
            }
        }
        names
    }

    /// Waits (up to `MAX_TOTP_WAITS` cycles) until every secret in `names` has at least
    /// its minimum validity remaining, returning the target timestamp in Unix milliseconds
    /// (`TotpCodeIssuer.getMoment`).
    pub async fn wait_for_fresh_moment_with<C, F, Fut>(
        &mut self,
        names: &[String],
        mut now_ms: C,
        mut sleep_fn: F,
    ) -> Result<u64, TotpError>
    where
        C: FnMut() -> u64,
        F: FnMut(Duration) -> Fut,
        Fut: Future<Output = ()>,
    {
        for name in names {
            if !self.secrets.contains_key(name) {
                return Err(TotpError::UnknownSecret(name.clone()));
            }
        }
        let mut moment = now_ms();
        for _ in 0..MAX_TOTP_WAITS {
            let mut wait_ms = 0u64;
            for name in names {
                if let Some(spec) = self.secrets.get(name) {
                    wait_ms = wait_ms.max(totp_wait_ms(spec.period, moment));
                }
            }
            if wait_ms == 0 {
                break;
            }
            sleep_fn(Duration::from_millis(wait_ms)).await;
            self.waited_in_ms = self.waited_in_ms.saturating_add(wait_ms);
            moment = now_ms().max(moment.saturating_add(wait_ms));
        }
        Ok(moment)
    }

    /// Generates and records a code for `name` at `unix_timestamp_secs`.
    pub fn issue_at(&mut self, name: &str, unix_timestamp_secs: u64) -> Result<String, TotpError> {
        let spec = self
            .secrets
            .get(name)
            .ok_or_else(|| TotpError::UnknownSecret(name.to_string()))?;
        let code = generate_totp_code(spec, unix_timestamp_secs)?;
        if !self.issued_codes.contains(&code) {
            self.issued_codes.push(code.clone());
        }
        Ok(code)
    }

    /// Generates and records a code for `name` using current UTC time without waiting.
    pub fn issue_now(&mut self, name: &str) -> Result<String, TotpError> {
        let now = u64::try_from(Utc::now().timestamp().max(0)).unwrap_or(0);
        self.issue_at(name, now)
    }

    /// Waits if the current code for `name` has less than its minimum validity left,
    /// then generates and records a fresh code using injectable clock and sleep functions.
    #[cfg(test)]
    pub async fn issue_with_clock<C, F, Fut>(
        &mut self,
        name: &str,
        now_ms: C,
        sleep_fn: F,
    ) -> Result<String, TotpError>
    where
        C: FnMut() -> u64,
        F: FnMut(Duration) -> Fut,
        Fut: Future<Output = ()>,
    {
        let names = vec![name.to_string()];
        let moment = self
            .wait_for_fresh_moment_with(&names, now_ms, sleep_fn)
            .await?;
        self.issue_at(name, moment / 1_000)
    }

    /// Waits if the current code for `name` is about to expire, then generates and records
    /// a fresh code using the UTC clock and `tokio::time::sleep`.
    #[cfg(test)]
    pub async fn issue(&mut self, name: &str) -> Result<String, TotpError> {
        self.issue_with_clock(name, utc_now_ms, tokio::time::sleep)
            .await
    }

    /// Replaces all `{{monitorSecrets.NAME}}` placeholders in `input` with freshly
    /// generated TOTP codes at `unix_timestamp_secs`.
    pub fn fill_at(&mut self, input: &str, unix_timestamp_secs: u64) -> Result<String, TotpError> {
        if !self.has_secrets() || !input.contains("{{monitorSecrets.") {
            return Ok(input.to_string());
        }
        let mut out = input.to_string();
        let names: Vec<String> = self.secrets.keys().cloned().collect();
        for name in names {
            let token = format!("{{{{monitorSecrets.{name}}}}}");
            if out.contains(&token) {
                let code = self.issue_at(&name, unix_timestamp_secs)?;
                out = out.replace(&token, &code);
            }
        }
        Ok(out)
    }

    /// Waits if any referenced TOTP secret in `inputs` has less than its minimum validity
    /// left, then fills all `{{monitorSecrets.NAME}}` placeholders across `inputs` at one
    /// consistent timestamp using injectable clock and sleep functions.
    pub async fn fill_many_with_clock<C, F, Fut>(
        &mut self,
        inputs: &[&str],
        now_ms: C,
        sleep_fn: F,
    ) -> Result<Vec<String>, TotpError>
    where
        C: FnMut() -> u64,
        F: FnMut(Duration) -> Fut,
        Fut: Future<Output = ()>,
    {
        let names = self.referenced_secret_names(inputs);
        if names.is_empty() {
            return Ok(inputs.iter().map(|s| (*s).to_string()).collect());
        }
        let moment = self
            .wait_for_fresh_moment_with(&names, now_ms, sleep_fn)
            .await?;
        let moment_secs = moment / 1_000;
        let mut filled = Vec::with_capacity(inputs.len());
        for input in inputs {
            filled.push(self.fill_at(input, moment_secs)?);
        }
        Ok(filled)
    }

    /// Waits if any referenced TOTP secret in `input` is about to expire, then fills all
    /// `{{monitorSecrets.NAME}}` placeholders using injectable clock and sleep functions.
    pub async fn fill_with_clock<C, F, Fut>(
        &mut self,
        input: &str,
        now_ms: C,
        sleep_fn: F,
    ) -> Result<String, TotpError>
    where
        C: FnMut() -> u64,
        F: FnMut(Duration) -> Fut,
        Fut: Future<Output = ()>,
    {
        let mut results = self
            .fill_many_with_clock(&[input], now_ms, sleep_fn)
            .await?;
        Ok(results.pop().unwrap_or_default())
    }

    /// Waits if any referenced TOTP secret in `inputs` is about to expire, then fills all
    /// placeholders across `inputs` at one consistent moment using the UTC clock.
    pub async fn fill_many(&mut self, inputs: &[&str]) -> Result<Vec<String>, TotpError> {
        self.fill_many_with_clock(inputs, utc_now_ms, tokio::time::sleep)
            .await
    }

    /// Waits if any referenced TOTP secret in `input` is about to expire, then fills all
    /// placeholders using the UTC clock.
    pub async fn fill(&mut self, input: &str) -> Result<String, TotpError> {
        self.fill_with_clock(input, utc_now_ms, tokio::time::sleep)
            .await
    }

    /// Masks every issued TOTP code in `text` with asterisks of matching length.
    pub fn redact_str(&self, text: &str) -> String {
        let mut out = text.to_string();
        // Issued codes are always 6-8 digits, never empty.
        for code in &self.issued_codes {
            out = out.replace(code, &"*".repeat(code.len()));
        }
        out
    }

    /// Recursively masks every issued TOTP code inside a `serde_json::Value`.
    pub fn redact_value(&self, value: &Value) -> Value {
        if self.issued_codes.is_empty() {
            return value.clone();
        }
        match value {
            Value::String(s) => Value::String(self.redact_str(s)),
            Value::Array(arr) => Value::Array(arr.iter().map(|v| self.redact_value(v)).collect()),
            Value::Object(map) => {
                let mut out = serde_json::Map::new();
                for (k, v) in map {
                    out.insert(self.redact_str(k), self.redact_value(v));
                }
                Value::Object(out)
            }
            other => other.clone(),
        }
    }
}

/// What `{{timestamp}}` and `{{random}}` stand for in the URL, the headers and the body of one
/// Website or API check. They stay the same at each of its attempts (`Monitor.ts`,
/// `resolveUrlPlaceholders`).
#[derive(Debug, Clone)]
pub struct DynamicValues {
    /// Seconds since 1970.
    timestamp: String,
    /// 32 hexadecimal characters.
    random: String,
}

impl DynamicValues {
    /// Those of a check that begins now.
    pub fn of_this_check() -> Self {
        Self {
            timestamp: Utc::now().timestamp().to_string(),
            random: Uuid::new_v4().simple().to_string(),
        }
    }

    /// `input` with them in the place of their placeholders.
    pub fn fill(&self, input: &str) -> String {
        input
            .replace("{{timestamp}}", &self.timestamp)
            .replace("{{random}}", &self.random)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use data_encoding::BASE32_NOPAD;
    use serde_json::json;
    use std::cell::{Cell, RefCell};

    impl TotpCodeIssuer {
        /// Replaces all `{{monitorSecrets.NAME}}` placeholders using the current UTC clock
        /// without waiting for expiring periods.
        fn fill_now(&mut self, input: &str) -> Result<String, TotpError> {
            let now = u64::try_from(Utc::now().timestamp().max(0)).unwrap_or(0);
            self.fill_at(input, now)
        }
    }

    /// Some sites hand out keys of as many characters as they like. The codes are those of the
    /// Node probe.
    #[test]
    fn a_key_whose_last_characters_fill_no_byte_makes_codes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for (key, expected) in [
            ("JBSWY3DPEHPK3PXP", ["996554", "071271", "752434"]),
            ("JBSWY3DPEHPK3PXPJ", ["996554", "071271", "752434"]),
            ("JBSWY3DPEHPK3PXPJB", ["083538", "880086", "341710"]),
            ("JBSWY3DPEHPK3PXPJBS", ["083538", "880086", "341710"]),
            ("JBSWY3DPEHPK3PXPJBSWZZ", ["662206", "485740", "824993"]),
        ] {
            let spec = TotpSecretSpec {
                secret: key.to_string(),
                algorithm: TotpAlgorithm::Sha1,
                digits: 6,
                period: 30,
            };
            let seconds = [59, 1_111_111_109, 20_000_000_000];
            let codes: Result<Vec<String>, TotpError> = seconds
                .iter()
                .map(|at| generate_totp_code(&spec, *at))
                .collect();
            assert_eq!(codes?, expected, "{key}");
        }
        Ok(())
    }

    #[test]
    fn rfc_6238_test_vectors_sha1_sha256_sha512() -> Result<(), Box<dyn std::error::Error>> {
        // RFC 6238 Appendix B test vectors (timestamp = 59s, 8 digits, period = 30s)
        // SHA1 seed "12345678901234567890" (20 bytes)
        let sha1_seed = BASE32_NOPAD.encode(b"12345678901234567890");
        let sha1_spec = TotpSecretSpec {
            secret: sha1_seed,
            algorithm: TotpAlgorithm::Sha1,
            digits: 8,
            period: 30,
        };
        assert_eq!(generate_totp_code(&sha1_spec, 59)?, "94287082");

        // SHA256 seed (32 bytes)
        let sha256_seed = BASE32_NOPAD.encode(b"12345678901234567890123456789012");
        let sha256_spec = TotpSecretSpec {
            secret: sha256_seed,
            algorithm: TotpAlgorithm::Sha256,
            digits: 8,
            period: 30,
        };
        assert_eq!(generate_totp_code(&sha256_spec, 59)?, "46119246");

        // SHA512 seed (64 bytes)
        let sha512_seed = BASE32_NOPAD
            .encode(b"1234567890123456789012345678901234567890123456789012345678901234");
        let sha512_spec = TotpSecretSpec {
            secret: sha512_seed,
            algorithm: TotpAlgorithm::Sha512,
            digits: 8,
            period: 30,
        };
        assert_eq!(generate_totp_code(&sha512_spec, 59)?, "90693936");

        // Error cases
        assert!(generate_totp_code(
            &TotpSecretSpec {
                secret: "JBSWY3DPEHPK3PXP".to_string(),
                algorithm: TotpAlgorithm::Sha1,
                digits: 4,
                period: 30,
            },
            59
        )
        .is_err());
        assert!(generate_totp_code(
            &TotpSecretSpec {
                secret: "JBSWY3DPEHPK3PXP".to_string(),
                algorithm: TotpAlgorithm::Sha1,
                digits: 6,
                period: 0,
            },
            59
        )
        .is_err());
        assert!(generate_totp_code(
            &TotpSecretSpec {
                secret: "   ".to_string(),
                algorithm: TotpAlgorithm::Sha1,
                digits: 6,
                period: 30,
            },
            59
        )
        .is_err());
        assert!(generate_totp_code(
            &TotpSecretSpec {
                secret: "!!!invalid!!!".to_string(),
                algorithm: TotpAlgorithm::Sha1,
                digits: 6,
                period: 30,
            },
            59
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn issuer_fills_redacts_and_expands_placeholders() -> Result<(), Box<dyn std::error::Error>> {
        let mut secrets = BTreeMap::new();
        secrets.insert(
            "MFA".to_string(),
            TotpSecretSpec {
                secret: "JBSW Y3DP EHPK 3PXP".to_string(),
                algorithm: TotpAlgorithm::Sha1,
                digits: 6,
                period: 30,
            },
        );
        let mut issuer = TotpCodeIssuer::new(secrets);
        assert!(issuer.has_secrets());
        let filled = issuer.fill_at("code={{monitorSecrets.MFA}}", 59)?;
        let code = filled.strip_prefix("code=").ok_or("missing prefix")?;
        assert_eq!(code.len(), 6);
        assert_eq!(issuer.redact_str(&filled), "code=******");

        let val = json!({ "msg": format!("used {code}"), "arr": [code, 1] });
        let redacted = issuer.redact_value(&val);
        assert_eq!(redacted["msg"], json!("used ******"));
        assert_eq!(redacted["arr"][0], json!("******"));

        // fill_now and issue_now work; unknown secret returns error
        let _ = issuer.issue_now("MFA")?;
        let _ = issuer.fill_now("{{monitorSecrets.MFA}}")?;
        assert!(matches!(
            issuer.issue_at("MISSING", 59),
            Err(TotpError::UnknownSecret(_))
        ));

        // Dynamic placeholders + serde defaults on TotpSecretSpec
        let deserialized: TotpSecretSpec =
            serde_json::from_str(r#"{"secret":"JBSWY3DPEHPK3PXP"}"#)?;
        assert_eq!(deserialized.digits, 6);
        assert_eq!(deserialized.period, 30);
        assert_eq!(deserialized.algorithm, TotpAlgorithm::Sha1);

        let before_secs = Utc::now().timestamp();
        let values = DynamicValues::of_this_check();
        let expanded = values.fill("https://a.test/?t={{timestamp}}&r={{random}}&r2={{random}}");
        let after_secs = Utc::now().timestamp();
        assert!(!expanded.contains("{{timestamp}}"));
        assert!(!expanded.contains("{{random}}"));
        let ts_raw = expanded
            .split("t=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .ok_or("missing timestamp query value")?;
        let parsed_secs: i64 = ts_raw.parse()?;
        assert!(
            parsed_secs >= before_secs && parsed_secs <= after_secs,
            "expected Unix seconds in [{before_secs}, {after_secs}], got {parsed_secs}"
        );
        // Must be Unix seconds (10 digits), never milliseconds (13 digits).
        assert!(
            ts_raw.len() <= 11,
            "timestamp should be Unix seconds, got {ts_raw}"
        );
        // The same text wherever it stands, and another one in the next check.
        let (_, random) = expanded.rsplit_once('=').ok_or("missing random value")?;
        assert!(expanded.ends_with(&format!("&r={random}&r2={random}")));
        let is_hexadecimal = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
        assert!(random.len() == 32 && random.chars().all(is_hexadecimal));
        assert_ne!(DynamicValues::of_this_check().fill("{{random}}"), random);
        assert_eq!(values.fill("plain"), "plain");
        Ok(())
    }

    #[test]
    fn filling_issues_codes_only_for_the_secrets_a_template_uses(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let spec = |secret: &str| TotpSecretSpec {
            secret: secret.to_string(),
            algorithm: TotpAlgorithm::Sha1,
            digits: 6,
            period: 30,
        };
        let mut issuer = TotpCodeIssuer::new(BTreeMap::from([
            ("UNUSED".to_string(), spec("GEZDGNBVGY3TQOJQ")),
            ("USED".to_string(), spec("JBSWY3DPEHPK3PXP")),
        ]));
        let filled = issuer.fill_at("code={{monitorSecrets.USED}}", 59)?;
        let expected = generate_totp_code(&spec("JBSWY3DPEHPK3PXP"), 59)?;
        assert_eq!(filled, format!("code={expected}"));
        assert_eq!(issuer.issued_codes, vec![expected]);
        Ok(())
    }

    #[test]
    fn dynamic_truncation_masks_the_sign_bit_at_the_nibble_offset() {
        // RFC 4226 §5.4 example digest: offset 0xa, value 0x50ef7f19.
        let digest = [
            0x1f, 0x86, 0x98, 0x69, 0x0e, 0x02, 0xca, 0x16, 0x61, 0x85, 0x50, 0xef, 0x7f, 0x19,
            0xda, 0x8e, 0x94, 0x5b, 0x55, 0x5a,
        ];
        assert_eq!(dynamic_truncate(&digest), 0x50ef_7f19);
        let mut high_bit = digest;
        high_bit[10] = 0xd0;
        assert_eq!(dynamic_truncate(&high_bit), 0x50ef_7f19);
    }

    #[test]
    fn totp_secret_spec_and_issuer_redact_secrets_in_debug(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let spec = TotpSecretSpec {
            secret: "JBSWY3DPEHPK3PXP".to_string(),
            algorithm: TotpAlgorithm::Sha1,
            digits: 6,
            period: 30,
        };
        let spec_dbg = format!("{spec:?}");
        assert!(spec_dbg.contains("[REDACTED]"));
        assert!(!spec_dbg.contains("JBSWY3DPEHPK3PXP"));

        let mut issuer = TotpCodeIssuer::new(BTreeMap::from([("AUTH".to_string(), spec)]));
        let code = issuer.issue_at("AUTH", 59)?;
        let issuer_dbg = format!("{issuer:?}");
        assert!(issuer_dbg.contains("[REDACTED]"));
        assert!(!issuer_dbg.contains("JBSWY3DPEHPK3PXP"));
        assert!(!issuer_dbg.contains(&code));
        Ok(())
    }

    #[test]
    fn minimum_validity_and_wait_match_node_totp_secret() {
        // 30s period -> min(5000, 10000) = 5000ms
        assert_eq!(totp_minimum_validity_ms(30), 5_000);
        // 9s period -> min(5000, 3000) = 3000ms
        assert_eq!(totp_minimum_validity_ms(9), 3_000);
        // 60s period -> 5000ms
        assert_eq!(totp_minimum_validity_ms(60), 5_000);

        // At 25_000ms of a 30_000ms period -> 5_000ms remaining -> no wait.
        assert_eq!(totp_wait_ms(30, 25_000), 0);
        // At 25_001ms -> 4_999ms remaining (< 5_000ms) -> waits 4_999ms for next period.
        assert_eq!(totp_wait_ms(30, 25_001), 4_999);
        // At 29_900ms -> 100ms remaining -> waits 100ms.
        assert_eq!(totp_wait_ms(30, 29_900), 100);
        // At 30_000ms (start of new period) -> 30_000ms remaining -> no wait.
        assert_eq!(totp_wait_ms(30, 30_000), 0);
        // Short period (9s, min validity 3000ms): at 6_001ms -> 2_999ms left -> waits 2_999ms.
        assert_eq!(totp_wait_ms(9, 6_001), 2_999);
        assert_eq!(totp_wait_ms(9, 6_000), 0);
    }

    #[tokio::test]
    async fn issuer_waits_for_next_period_when_code_is_near_expiry(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let spec = TotpSecretSpec {
            secret: "JBSWY3DPEHPK3PXP".to_string(),
            algorithm: TotpAlgorithm::Sha1,
            digits: 6,
            period: 30,
        };
        let mut issuer = TotpCodeIssuer::new(BTreeMap::from([("MFA".to_string(), spec.clone())]));

        // Start clock at 28_500ms (1_500ms left in period 0, below 5_000ms minimum validity).
        let clock = Cell::new(28_500u64);
        let slept = RefCell::new(Vec::<u64>::new());
        let filled = issuer
            .fill_with_clock(
                "code={{monitorSecrets.MFA}}",
                || clock.get(),
                |dur| {
                    let ms = u64::try_from(dur.as_millis()).unwrap_or(0);
                    slept.borrow_mut().push(ms);
                    clock.set(clock.get() + ms);
                    async {}
                },
            )
            .await?;

        assert_eq!(*slept.borrow(), vec![1_500]);
        assert_eq!(issuer.waited_in_ms(), 1_500);
        // Code issued must be for period 1 (at 30s), NOT the expiring period 0 (at 28s).
        let period0_code = generate_totp_code(&spec, 28)?;
        let period1_code = generate_totp_code(&spec, 30)?;
        assert_ne!(period0_code, period1_code);
        assert_eq!(filled, format!("code={period1_code}"));

        // When plenty of time remains (31_000ms -> 29_000ms left), no wait occurs.
        let mut issuer2 = TotpCodeIssuer::new(BTreeMap::from([("MFA".to_string(), spec)]));
        let slept2 = RefCell::new(Vec::<u64>::new());
        let code2 = issuer2
            .issue_with_clock(
                "MFA",
                || 31_000u64,
                |dur| {
                    slept2
                        .borrow_mut()
                        .push(u64::try_from(dur.as_millis()).unwrap_or(0));
                    async {}
                },
            )
            .await?;
        assert!(slept2.borrow().is_empty());
        assert_eq!(issuer2.waited_in_ms(), 0);
        assert_eq!(code2, period1_code);
        Ok(())
    }

    #[test]
    fn totp_secret_spec_serializes_period_in_seconds_and_accepts_legacy_period_alias(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let spec = TotpSecretSpec {
            secret: "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ".to_string(),
            algorithm: TotpAlgorithm::Sha256,
            digits: 8,
            period: 600,
        };
        let serialized = serde_json::to_value(&spec)?;
        assert_eq!(serialized["periodInSeconds"], 600);
        assert!(serialized.get("period").is_none());

        let from_canonical: TotpSecretSpec = serde_json::from_value(serialized)?;
        assert_eq!(from_canonical.period, 600);

        let from_legacy: TotpSecretSpec = serde_json::from_str(
            r#"{"secret":"GEZDGNBVGY3TQOJQ","algorithm":"SHA1","digits":6,"period":45}"#,
        )?;
        assert_eq!(from_legacy.period, 45);
        Ok(())
    }

    #[test]
    fn record_issued_codes_deduplicates_skips_empty_and_redacts() {
        let mut issuer = TotpCodeIssuer::new(BTreeMap::new());
        issuer.record_issued_codes(&[
            String::new(),
            "123456".to_string(),
            "123456".to_string(),
            "654321".to_string(),
        ]);
        assert_eq!(issuer.issued_codes, vec!["123456", "654321"]);
        let redacted = issuer.redact_str("entered 123456 then 654321");
        assert!(!redacted.contains("123456"));
        assert!(!redacted.contains("654321"));
    }
}
