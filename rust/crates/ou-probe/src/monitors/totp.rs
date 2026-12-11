//! RFC 6238 TOTP (SHA1/SHA256/SHA512) one-time code generation, template
//! expansion (`{{monitorSecrets.NAME}}`, `{{timestamp}}`, `{{random}}`), and
//! automatic redaction so generated codes never appear in logs, errors, or results.

use chrono::Utc;
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use std::collections::BTreeMap;
use thiserror::Error;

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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Time step period in seconds (default `30`).
    #[serde(default = "default_period")]
    pub period: u64,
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
    let key = BASE32_NOPAD
        .decode(cleaned.as_bytes())
        .map_err(|e| TotpError::InvalidSecret(e.to_string()))?;

    let counter = unix_timestamp_secs / spec.period;
    let counter_bytes = counter.to_be_bytes();

    let digest: Vec<u8> = match spec.algorithm {
        TotpAlgorithm::Sha1 => {
            let mut mac = Hmac::<Sha1>::new_from_slice(&key)
                .map_err(|e| TotpError::InvalidSecret(e.to_string()))?;
            mac.update(&counter_bytes);
            mac.finalize().into_bytes().to_vec()
        }
        TotpAlgorithm::Sha256 => {
            let mut mac = Hmac::<Sha256>::new_from_slice(&key)
                .map_err(|e| TotpError::InvalidSecret(e.to_string()))?;
            mac.update(&counter_bytes);
            mac.finalize().into_bytes().to_vec()
        }
        TotpAlgorithm::Sha512 => {
            let mut mac = Hmac::<Sha512>::new_from_slice(&key)
                .map_err(|e| TotpError::InvalidSecret(e.to_string()))?;
            mac.update(&counter_bytes);
            mac.finalize().into_bytes().to_vec()
        }
    };

    let last = *digest
        .last()
        .ok_or_else(|| TotpError::InvalidSecret("empty HMAC output".to_string()))?;
    let offset = usize::from(last & 0x0f);
    if offset + 4 > digest.len() {
        return Err(TotpError::InvalidSecret(
            "HMAC output too short".to_string(),
        ));
    }
    let binary = (u32::from(digest[offset] & 0x7f) << 24)
        | (u32::from(digest[offset + 1]) << 16)
        | (u32::from(digest[offset + 2]) << 8)
        | u32::from(digest[offset + 3]);

    let modulo = 10u32.pow(spec.digits);
    let code = binary % modulo;
    let width = usize::try_from(spec.digits).unwrap_or(6);
    Ok(format!("{code:0width$}"))
}

/// Stateful TOTP code issuer and redactor for a single monitor check execution.
#[derive(Debug, Default, Clone)]
pub struct TotpCodeIssuer {
    secrets: BTreeMap<String, TotpSecretSpec>,
    issued_codes: Vec<String>,
}

impl TotpCodeIssuer {
    /// Creates an issuer populated with `secrets`.
    pub fn new(secrets: BTreeMap<String, TotpSecretSpec>) -> Self {
        Self {
            secrets,
            issued_codes: Vec::new(),
        }
    }

    /// Returns `true` if any TOTP secrets are configured.
    pub fn has_secrets(&self) -> bool {
        !self.secrets.is_empty()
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

    /// Generates and records a code for `name` using current UTC time.
    pub fn issue_now(&mut self, name: &str) -> Result<String, TotpError> {
        let now = u64::try_from(Utc::now().timestamp().max(0)).unwrap_or(0);
        self.issue_at(name, now)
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

    /// Replaces all `{{monitorSecrets.NAME}}` placeholders using the current UTC clock.
    pub fn fill_now(&mut self, input: &str) -> Result<String, TotpError> {
        let now = u64::try_from(Utc::now().timestamp().max(0)).unwrap_or(0);
        self.fill_at(input, now)
    }

    /// Masks every issued TOTP code in `text` with asterisks of matching length.
    pub fn redact_str(&self, text: &str) -> String {
        let mut out = text.to_string();
        for code in &self.issued_codes {
            if !code.is_empty() {
                let mask = "*".repeat(code.len());
                out = out.replace(code, &mask);
            }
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

/// Expands `{{timestamp}}` (UTC epoch ms) and `{{random}}` (16-char lowercase hex)
/// placeholders inside Website/API monitor URLs, headers, and bodies.
pub fn expand_dynamic_placeholders(input: &str) -> String {
    if !input.contains("{{") {
        return input.to_string();
    }
    let mut out = input.to_string();
    if out.contains("{{timestamp}}") {
        let ts = Utc::now().timestamp_millis().to_string();
        out = out.replace("{{timestamp}}", &ts);
    }
    while out.contains("{{random}}") {
        let random_val: u64 = rand::thread_rng().gen();
        let hex = format!("{random_val:016x}");
        out = out.replacen("{{random}}", &hex, 1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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

        let expanded = expand_dynamic_placeholders(
            "https://a.test/?t={{timestamp}}&r={{random}}&r2={{random}}",
        );
        assert!(!expanded.contains("{{timestamp}}"));
        assert!(!expanded.contains("{{random}}"));
        assert_eq!(expand_dynamic_placeholders("plain"), "plain");
        Ok(())
    }
}
