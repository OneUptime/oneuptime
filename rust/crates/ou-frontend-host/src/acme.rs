//! Real RFC 8555 ACME v2 client, PostgreSQL/in-memory ACME storage, `acme-dns` DNS-01 provider,
//! PKCS#10 DER CSR generation, proportional certificate renewal (`CertificateLifetime.ts`),
//! structured RFC 7807 ACME error classification (`CertificateOrderError.ts`), uploaded custom
//! domain certificate validation (`UploadedCertificate.ts`), and actionable custom domain owner
//! notice classification (`CustomDomainCertificateNotices.ts`) (`#14444`).

use crate::tls::{
    acme_dns01_txt_value, certificate_covers_host, compile_certified_key, normalize_hostname,
    parse_pem_blocks, parse_x509_der, read_der_tlv, AcmeChallengeStore, AcmeConfig, Dns01Provider,
    TlsError,
};
use async_trait::async_trait;
use aws_lc_rs::error::Unspecified;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{
    EcdsaKeyPair, EcdsaSigningAlgorithm, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING,
    ECDSA_P256_SHA256_FIXED_SIGNING, ECDSA_P384_SHA384_FIXED_SIGNING, RSA_PKCS1_SHA256,
};
use base64::alphabet;
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD as BASE64_URL};
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use hmac::{Hmac, Mac};
use ou_admin::certificates::{EncryptionSecrets, ACME_ACCOUNT_KEY_RECORD_DOMAIN};
use ou_http_kit::trusting_process_roots;
use parking_lot::RwLock;
use rustls::sign::CertifiedKey;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, PrivateSec1KeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

// ============================================================================
// Proportional Certificate Lifetime & Renewal Policy (`CertificateLifetime.ts`)
// ============================================================================

/// Reference certificate lifetime (Let's Encrypt 90 days) for proportional renewal lead times.
pub const LEAD_TIME_LIFETIME_DAYS: i64 = 90;

/// Default renewal lead time for 90-day primary-host and custom-domain certificates (30 days).
pub const DEFAULT_RENEWAL_LEAD_DAYS: i64 = 30;

/// Default threshold below which an expiring certificate warrants an admin/owner warning (14 days).
pub const DEFAULT_EXPIRY_WARN_DAYS: i64 = 14;

/// Computes the proportional renewal or warning lead time for a certificate (`CertificateLifetime.ts`).
///
/// For certificates whose lifetime is >= 89 days (or when `issued_at` is unknown), returns
/// `lead_time` unchanged. For shorter-lived certificates (e.g. step-ca 24h or Vault 30d),
/// scales `lead_time` proportionally to `lifetime / 90 days` (e.g. 30d of 90d -> 8h of 24h).
pub fn proportional_lead_time(
    lead_time: ChronoDuration,
    issued_at: Option<DateTime<Utc>>,
    expires_at: DateTime<Utc>,
) -> ChronoDuration {
    let Some(issued) = issued_at else {
        return lead_time;
    };
    let lifetime_ms = (expires_at - issued).num_milliseconds();
    let full_lifetime_ms = ChronoDuration::days(LEAD_TIME_LIFETIME_DAYS).num_milliseconds();
    let day_ms = ChronoDuration::days(1).num_milliseconds();
    if lifetime_ms <= 0 || lifetime_ms >= full_lifetime_ms - day_ms {
        return lead_time;
    }
    let scaled =
        (lead_time.num_milliseconds() as f64) * ((lifetime_ms as f64) / (full_lifetime_ms as f64));
    ChronoDuration::milliseconds(scaled.round().max(1.0) as i64)
}

/// Returns `true` when a stored certificate has expired or entered its proportional renewal window
/// at timestamp `now`.
pub fn certificate_needs_renewal(
    issued_at: Option<DateTime<Utc>>,
    expires_at: DateTime<Utc>,
    lead_time: ChronoDuration,
    now: DateTime<Utc>,
) -> bool {
    let effective_lead = proportional_lead_time(lead_time, issued_at, expires_at);
    now + effective_lead >= expires_at
}

// ============================================================================
// Uploaded Custom Domain Certificate Validation (`UploadedCertificate.ts`)
// ============================================================================

/// Refusal when either certificate or private key is missing (`UploadedCertificateRefusals.ts`).
pub const UPLOADED_CERTIFICATE_MISSING_MESSAGE: &str =
    "To serve your own certificate, add both the certificate and its private key.";

/// Refusal when the PEM certificate cannot be parsed.
pub const UPLOADED_CERTIFICATE_UNREADABLE_MESSAGE: &str =
    "The certificate could not be read. Paste it in PEM format, starting with -----BEGIN CERTIFICATE-----.";

/// Refusal when the leaf certificate has already expired.
pub const UPLOADED_CERTIFICATE_EXPIRED_MESSAGE: &str =
    "The certificate has expired, so browsers would refuse it. Paste the renewed certificate.";

/// Refusal when the leaf certificate's `notBefore` is in the future.
pub const UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE: &str =
    "The certificate is not valid yet, so browsers would refuse it. Paste it once its validity has started, or paste one that is valid now.";

/// Refusal when neither SANs nor CN (including single-label wildcards) cover the custom domain.
pub const UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE: &str =
    "The certificate is not for this domain: none of its names, wildcards included, covers it. Paste a certificate issued for this domain.";

/// Refusal when the private key PEM cannot be parsed.
pub const UPLOADED_KEY_UNREADABLE_MESSAGE: &str =
    "The private key could not be read. Paste it in PEM format, starting with -----BEGIN PRIVATE KEY-----.";

/// Refusal when the private key is encrypted with a passphrase.
pub const UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE: &str =
    "The private key is protected by a passphrase. Paste it without one: the server has to read it to serve the certificate.";

/// Refusal when the private key does not match the leaf (first) certificate in the chain.
pub const UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE: &str =
    "The private key does not belong to this certificate. Paste the private key the certificate was issued for.";

/// Structured refusal from validating a customer-uploaded certificate/key pair.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct UploadedCertificateError {
    /// Exact Dashboard-localized refusal sentence (never quotes key or cert material).
    pub message: &'static str,
}

/// Validated customer-uploaded certificate ready to be saved on `StatusPageDomain`,
/// `DashboardDomain`, or `FormDomain`.
#[derive(Clone, PartialEq, Eq)]
pub struct ValidatedUploadedCertificate {
    /// Trimmed PEM certificate chain.
    pub certificate_pem: String,
    /// Trimmed PEM private key.
    pub private_key_pem: String,
    /// Leaf certificate `notBefore` timestamp.
    pub issued_at: DateTime<Utc>,
    /// Leaf certificate `notAfter` timestamp (saved to `customCertificateExpiresAt`).
    pub expires_at: DateTime<Utc>,
}

impl fmt::Debug for ValidatedUploadedCertificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValidatedUploadedCertificate")
            .field("issued_at", &self.issued_at)
            .field("expires_at", &self.expires_at)
            .field("private_key_pem", &"[REDACTED]")
            .finish()
    }
}

/// Validates a customer-uploaded custom domain certificate and private key against `domain` at
/// timestamp `now` (`UploadedCertificate.ts`). Never logs or quotes private key material.
pub fn validate_uploaded_custom_domain_certificate(
    domain: &str,
    cert_pem: Option<&str>,
    key_pem: Option<&str>,
    now: DateTime<Utc>,
) -> Result<ValidatedUploadedCertificate, UploadedCertificateError> {
    let cert_trimmed = cert_pem.map(str::trim).unwrap_or("");
    let key_trimmed = key_pem.map(str::trim).unwrap_or("");
    if cert_trimmed.is_empty() || key_trimmed.is_empty() {
        return Err(UploadedCertificateError {
            message: UPLOADED_CERTIFICATE_MISSING_MESSAGE,
        });
    }

    // 1. Parse PEM certificate blocks and verify leaf X.509 structure.
    let mut cert_ders: Vec<CertificateDer<'static>> = Vec::new();
    let mut leaf_info = None;
    for (label, decoded) in parse_pem_blocks(cert_trimmed) {
        if label != "CERTIFICATE" {
            continue;
        }
        let der = decoded.map_err(|_| UploadedCertificateError {
            message: UPLOADED_CERTIFICATE_UNREADABLE_MESSAGE,
        })?;
        let parsed = parse_x509_der(&der).map_err(|_| UploadedCertificateError {
            message: UPLOADED_CERTIFICATE_UNREADABLE_MESSAGE,
        })?;
        if leaf_info.is_none() {
            leaf_info = Some(parsed);
        }
        cert_ders.push(CertificateDer::from(der));
    }
    let Some(leaf) = leaf_info else {
        return Err(UploadedCertificateError {
            message: UPLOADED_CERTIFICATE_UNREADABLE_MESSAGE,
        });
    };

    // 2. Validate private key PEM (reject passphrase-encrypted keys explicitly).
    if key_trimmed.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----")
        || key_trimmed.contains("Proc-Type: 4,ENCRYPTED")
    {
        return Err(UploadedCertificateError {
            message: UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE,
        });
    }
    let key_der = parse_uploaded_key_der(key_trimmed)?;
    let signing_key =
        rustls::crypto::aws_lc_rs::sign::any_supported_type(&key_der).map_err(|_| {
            UploadedCertificateError {
                message: UPLOADED_KEY_UNREADABLE_MESSAGE,
            }
        })?;

    // 3. Verify private key matches the leaf (first) certificate in the chain.
    let candidate = CertifiedKey::new(cert_ders, signing_key);
    if candidate.keys_match().is_err() {
        return Err(UploadedCertificateError {
            message: UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE,
        });
    }

    // 4. Verify validity window at `now`.
    if leaf.not_after <= now {
        return Err(UploadedCertificateError {
            message: UPLOADED_CERTIFICATE_EXPIRED_MESSAGE,
        });
    }
    if leaf.not_before > now {
        return Err(UploadedCertificateError {
            message: UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE,
        });
    }

    // 5. Verify leaf SANs / CN cover `domain` (wildcards supported).
    let normalized_domain = normalize_hostname(domain);
    if !normalized_domain.is_empty() && !certificate_covers_host(&leaf, &normalized_domain) {
        return Err(UploadedCertificateError {
            message: UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE,
        });
    }

    Ok(ValidatedUploadedCertificate {
        certificate_pem: cert_trimmed.to_string(),
        private_key_pem: key_trimmed.to_string(),
        issued_at: leaf.not_before,
        expires_at: leaf.not_after,
    })
}

fn parse_uploaded_key_der(
    key_pem: &str,
) -> Result<PrivateKeyDer<'static>, UploadedCertificateError> {
    for (label, decoded) in parse_pem_blocks(key_pem) {
        if !label.ends_with("PRIVATE KEY") {
            continue;
        }
        let der = decoded.map_err(|_| UploadedCertificateError {
            message: UPLOADED_KEY_UNREADABLE_MESSAGE,
        })?;
        return match label.as_str() {
            "PRIVATE KEY" => Ok(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(der))),
            "EC PRIVATE KEY" => Ok(PrivateKeyDer::Sec1(PrivateSec1KeyDer::from(der))),
            "RSA PRIVATE KEY" => Ok(PrivateKeyDer::Pkcs1(der.into())),
            _ => Err(UploadedCertificateError {
                message: UPLOADED_KEY_UNREADABLE_MESSAGE,
            }),
        };
    }
    Err(UploadedCertificateError {
        message: UPLOADED_KEY_UNREADABLE_MESSAGE,
    })
}

// ============================================================================
// Structured RFC 7807 ACME Error Classification & Actionable Owner Notices
// ============================================================================

/// RFC 7807 ACME problem details object returned by an ACME server or authorization challenge.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcmeProblemDetails {
    /// RFC 8555 error URN (e.g. `"urn:ietf:params:acme:error:caa"`).
    #[serde(rename = "type", default)]
    pub problem_type: String,
    /// Human-readable CA error detail.
    #[serde(default)]
    pub detail: String,
    /// HTTP status code if reported.
    #[serde(default)]
    pub status: Option<u16>,
    /// Optional subproblems.
    #[serde(default)]
    pub subproblems: Vec<AcmeProblemDetails>,
}

/// Root cause category of an ACME order failure (`CertificateOrderFailureCause.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CertificateOrderFailureCause {
    /// DNS resolution failure (NXDOMAIN, SERVFAIL, missing record).
    Dns,
    /// CAA record forbids this CA from issuing for the domain.
    Caa,
    /// CA could not reach port 80 / connection refused / timeout.
    Connection,
    /// Port 80 responded with wrong content (another server or proxy stripping challenge path).
    IncorrectResponse,
    /// Account-wide CA rate limit (operator/installation side, not customer DNS!).
    RateLimitedAccount,
    /// Per-domain CA rate limit.
    RateLimitedDomain,
    /// CA rejected the domain name (private/reserved/disallowed TLD).
    RejectedName,
    /// External Account Binding rejected by CA (operator configuration error).
    EabError,
    /// ACME server unreachable / network / proxy error (operator side).
    ServerUnreachable,
    /// Other CA or protocol error.
    Other,
}

/// Who can take action on a certificate failure (`CertificateOrderFailureSide`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CertificateOrderFailureSide {
    /// Customer/project owner can fix (e.g. DNS CNAME, CAA record, proxy stripping path).
    Customer,
    /// OneUptime operator/server admin must fix (e.g. EAB config, CA unreachable, account rate limit, port 80 closed globally).
    Operator,
    /// Transient issue; OneUptime will retry automatically.
    Temporary,
}

/// Classified certificate order error with real reason and actionable guidance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifiedCertificateError {
    /// Categorized cause.
    pub cause: CertificateOrderFailureCause,
    /// Responsible side (`Customer`, `Operator`, or `Temporary`).
    pub side: CertificateOrderFailureSide,
    /// Real human-readable reason (suitable for UI, logs, and owner/admin emails).
    pub reason: String,
    /// Raw CA detail, if any.
    pub detail: String,
    /// Optional retry timestamp from `Retry-After`.
    pub retry_after: Option<DateTime<Utc>>,
}

/// Classifies an RFC 7807 ACME problem into a truthful cause, responsible side, and exact
/// actionable reason (`CertificateOrderError.ts`). Never blames customer DNS for CA/server errors.
pub fn classify_acme_problem(
    problem: &AcmeProblemDetails,
    domain: &str,
    authority_name: &str,
    is_primary_host: bool,
    retry_after: Option<DateTime<Utc>>,
) -> ClassifiedCertificateError {
    let active = problem.subproblems.first().unwrap_or(problem);
    let kind = active.problem_type.to_ascii_lowercase();
    let detail = active.detail.trim().to_string();
    let detail_lc = detail.to_ascii_lowercase();

    if kind.ends_with(":caa") || detail_lc.contains("caa record") {
        return ClassifiedCertificateError {
            cause: CertificateOrderFailureCause::Caa,
            side: CertificateOrderFailureSide::Customer,
            reason: format!(
                "A CAA DNS record on {domain} forbids {authority_name} from issuing a certificate. Add a CAA record allowing {authority_name} to issue for {domain}. ({detail})"
            ),
            detail,
            retry_after,
        };
    }

    if kind.ends_with(":dns")
        || detail_lc.contains("nxdomain")
        || detail_lc.contains("dns problem")
        || detail_lc.contains("servfail")
    {
        return ClassifiedCertificateError {
            cause: CertificateOrderFailureCause::Dns,
            side: CertificateOrderFailureSide::Customer,
            reason: format!("{authority_name} could not resolve DNS for {domain}: {detail}"),
            detail,
            retry_after,
        };
    }

    if kind.ends_with(":connection")
        || detail_lc.contains("connection refused")
        || detail_lc.contains("timeout during connect")
    {
        let side = if is_primary_host {
            CertificateOrderFailureSide::Operator
        } else {
            CertificateOrderFailureSide::Customer
        };
        return ClassifiedCertificateError {
            cause: CertificateOrderFailureCause::Connection,
            side,
            reason: format!(
                "{authority_name} could not reach {domain} on port 80: open port 80 and verify the domain points to OneUptime. ({detail})"
            ),
            detail,
            retry_after,
        };
    }

    if kind.ends_with(":unauthorized")
        && (detail_lc.contains("invalid response")
            || detail_lc.contains("incorrect")
            || detail_lc.contains("key authorization"))
    {
        return ClassifiedCertificateError {
            cause: CertificateOrderFailureCause::IncorrectResponse,
            side: CertificateOrderFailureSide::Customer,
            reason: format!(
                "Port 80 of {domain} reached another server or a proxy that did not pass /.well-known/acme-challenge/ to OneUptime. ({detail})"
            ),
            detail,
            retry_after,
        };
    }

    if kind.ends_with(":ratelimited") || active.status == Some(429) {
        let is_account = detail_lc.contains("new orders")
            || detail_lc.contains("account")
            || detail_lc.contains("registrations");
        let retry_clause = retry_after
            .map(|dt| format!(" Retry after {}.", dt.format("%Y-%m-%d %H:%M UTC")))
            .unwrap_or_default();
        return if is_account {
            ClassifiedCertificateError {
                cause: CertificateOrderFailureCause::RateLimitedAccount,
                side: CertificateOrderFailureSide::Operator,
                reason: format!(
                    "Nothing to change on {domain}: this installation's {authority_name} account hit a rate limit.{retry_clause} ({detail})"
                ),
                detail,
                retry_after,
            }
        } else {
            ClassifiedCertificateError {
                cause: CertificateOrderFailureCause::RateLimitedDomain,
                side: CertificateOrderFailureSide::Temporary,
                reason: format!(
                    "{authority_name} rate-limited certificate orders for {domain}.{retry_clause} OneUptime will retry automatically. ({detail})"
                ),
                detail,
                retry_after,
            }
        };
    }

    if kind.ends_with(":externalaccountrequired")
        || detail_lc.contains("external account binding")
        || detail_lc.contains("eab")
    {
        return ClassifiedCertificateError {
            cause: CertificateOrderFailureCause::EabError,
            side: CertificateOrderFailureSide::Operator,
            reason: format!(
                "{authority_name} rejected this server's External Account Binding (ACME_EAB_KID / ACME_EAB_HMAC_KEY) credentials: {detail}"
            ),
            detail,
            retry_after,
        };
    }

    if kind.ends_with(":rejectedidentifier") || kind.ends_with(":unsupportedidentifier") {
        return ClassifiedCertificateError {
            cause: CertificateOrderFailureCause::RejectedName,
            side: if is_primary_host {
                CertificateOrderFailureSide::Operator
            } else {
                CertificateOrderFailureSide::Customer
            },
            reason: format!(
                "{authority_name} refuses to issue a certificate for {domain}: {detail}"
            ),
            detail,
            retry_after,
        };
    }

    ClassifiedCertificateError {
        cause: CertificateOrderFailureCause::Other,
        side: CertificateOrderFailureSide::Temporary,
        reason: if detail.is_empty() {
            format!("{authority_name} certificate order for {domain} failed ({kind}).")
        } else {
            format!("{authority_name} certificate order for {domain} failed: {detail}")
        },
        detail,
        retry_after,
    }
}

/// Decision on whether project owners should receive a certificate notice email
/// (`CustomDomainCertificateNotices.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerCertificateNoticeDecision {
    /// Do not email project owners (e.g. operator-side problem, healthy cert, or transient failure).
    DoNotEmail,
    /// Email project owners with an actionable, truthful reason.
    EmailOwners {
        /// Stable problem identifier.
        problem: &'static str,
        /// Exact human-readable reason for the email body.
        reason: String,
    },
}

/// Evaluates whether a custom domain's certificate state warrants emailing project owners:
/// - Never emails owners for operator-side or temporary CA issues (no daily spam blaming DNS!).
/// - Emails owners when their uploaded certificate expires within 30 or 7 days (or has expired).
/// - Emails owners when a customer-actionable renewal/order failure has persisted >= 24h while
///   the certificate is missing or has < 21 days left.
pub fn evaluate_owner_certificate_notice(
    domain: &str,
    is_custom_certificate: bool,
    cert_expires_at: Option<DateTime<Utc>>,
    last_failure: Option<&ClassifiedCertificateError>,
    failure_persisted_for: ChronoDuration,
    now: DateTime<Utc>,
) -> OwnerCertificateNoticeDecision {
    if is_custom_certificate {
        if let Some(exp) = cert_expires_at {
            if exp <= now {
                return OwnerCertificateNoticeDecision::EmailOwners {
                    problem: "uploaded-certificate-expired",
                    reason: format!(
                        "The uploaded certificate for {domain} expired on {}. Upload a renewed certificate to restore HTTPS.",
                        exp.format("%Y-%m-%d")
                    ),
                };
            }
            let days_left = (exp - now).num_days();
            if days_left <= 30 {
                return OwnerCertificateNoticeDecision::EmailOwners {
                    problem: if days_left <= 7 {
                        "uploaded-certificate-expiring-7d"
                    } else {
                        "uploaded-certificate-expiring-30d"
                    },
                    reason: format!(
                        "The uploaded certificate for {domain} expires on {} ({days_left} days left). Upload a renewed certificate before then.",
                        exp.format("%Y-%m-%d")
                    ),
                };
            }
        }
        return OwnerCertificateNoticeDecision::DoNotEmail;
    }

    let Some(failure) = last_failure else {
        return OwnerCertificateNoticeDecision::DoNotEmail;
    };
    if failure.side != CertificateOrderFailureSide::Customer {
        return OwnerCertificateNoticeDecision::DoNotEmail;
    }
    if failure_persisted_for < ChronoDuration::hours(24) {
        return OwnerCertificateNoticeDecision::DoNotEmail;
    }
    let urgent = cert_expires_at.is_none_or(|exp| exp - now < ChronoDuration::days(21));
    if !urgent {
        return OwnerCertificateNoticeDecision::DoNotEmail;
    }

    OwnerCertificateNoticeDecision::EmailOwners {
        problem: "managed-certificate-renewal-failed",
        reason: failure.reason.clone(),
    }
}

// ============================================================================
// `acme-dns` DNS-01 Provider (`ACME_DNS_PROVIDER=acme-dns`)
// ============================================================================

/// `acme-dns` HTTP API DNS-01 provider (`ACME_DNS_PROVIDER=acme-dns`, `AcmeDnsChallenge.ts`).
#[derive(Debug, Clone)]
pub struct AcmeDns01Provider {
    api_base: String,
    username: String,
    password: String,
    subdomain: String,
    client: reqwest::Client,
}

impl AcmeDns01Provider {
    /// Creates an `acme-dns` provider targeting `api_base` (e.g. `https://auth.acme-dns.io`).
    pub fn new(
        api_base: impl Into<String>,
        username: impl Into<String>,
        password: impl Into<String>,
        subdomain: impl Into<String>,
    ) -> Result<Self, TlsError> {
        let client = trusting_process_roots(reqwest::Client::builder())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| TlsError::Acme(format!("HTTP client setup failed: {e}")))?;
        Ok(Self {
            api_base: api_base.into().trim_end_matches('/').to_string(),
            username: username.into(),
            password: password.into(),
            subdomain: subdomain.into(),
            client,
        })
    }
}

#[async_trait]
impl Dns01Provider for AcmeDns01Provider {
    async fn create_txt_record(&self, _domain: &str, txt_value: &str) -> Result<String, TlsError> {
        let url = format!("{}/update", self.api_base);
        let resp = self
            .client
            .post(&url)
            .header("X-Api-User", &self.username)
            .header("X-Api-Key", &self.password)
            .json(&serde_json::json!({
                "subdomain": self.subdomain,
                "txt": txt_value
            }))
            .send()
            .await
            .map_err(|e| TlsError::Acme(format!("acme-dns update TXT failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(TlsError::Acme(format!(
                "acme-dns update TXT HTTP {}",
                resp.status().as_u16()
            )));
        }
        Ok(self.subdomain.clone())
    }

    async fn verify_txt_record(&self, _domain: &str, _txt_value: &str) -> Result<bool, TlsError> {
        // acme-dns updates its authoritative TXT ring synchronously on POST /update.
        Ok(true)
    }

    async fn delete_txt_record(&self, _domain: &str, _record_id: &str) -> Result<(), TlsError> {
        // acme-dns maintains a fixed 2-slot TXT ring and does not expose a delete endpoint.
        Ok(())
    }
}

// ============================================================================
// ACME Persistent Storage Trait (`PgAcmeStorage` + `InMemoryAcmeStorage`)
// ============================================================================

/// Stored ACME certificate row (`AcmeCertificate` table).
#[derive(Clone, PartialEq, Eq)]
pub struct StoredAcmeCertificate {
    /// Normalized domain name.
    pub domain: String,
    /// Full PEM certificate chain (leaf first).
    pub certificate_pem: String,
    /// Private key PEM: empty when [`PgAcmeStorage`] keeps one it cannot decrypt.
    pub private_key_pem: String,
    /// Certificate `notBefore` (`issuedAt`).
    pub issued_at: DateTime<Utc>,
    /// Certificate `notAfter` (`expiresAt`).
    pub expires_at: DateTime<Utc>,
}

impl fmt::Debug for StoredAcmeCertificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredAcmeCertificate")
            .field("domain", &self.domain)
            .field("issued_at", &self.issued_at)
            .field("expires_at", &self.expires_at)
            .field("private_key_pem", &"[REDACTED]")
            .finish()
    }
}

/// Persistent backing store for ACME account keys, HTTP-01 challenges, and issued certificates.
#[async_trait]
pub trait AcmeStorage: Send + Sync + fmt::Debug {
    /// Loads the installation's ACME account private key as it was stored (a PEM, or a PEM
    /// encoded in base64, as [`decode_account_key`] reads it), or `None` when none is stored.
    async fn load_account_key(&self) -> Result<Option<String>, TlsError>;
    /// Stores `key_pem` as the installation's ACME account private key when none is stored yet,
    /// and returns the key stored now: `key_pem`, or the one stored before it. A stored key is
    /// never replaced, since the installation's ACME account is that key's (Node's
    /// `persistAcmeAccountKeyToDatabase` with `preferExisting`).
    async fn create_account_key(&self, key_pem: &str) -> Result<String, TlsError>;
    /// Persists an HTTP-01 challenge (`token` -> `key_authorization`) for `domain`.
    async fn save_http01_challenge(
        &self,
        domain: &str,
        token: &str,
        key_authorization: &str,
    ) -> Result<(), TlsError>;
    /// Deletes an HTTP-01 challenge after validation completes or fails.
    async fn delete_http01_challenge(&self, token: &str) -> Result<(), TlsError>;
    /// Reads the latest stored ACME certificate for `domain`.
    async fn get_certificate(
        &self,
        domain: &str,
    ) -> Result<Option<StoredAcmeCertificate>, TlsError>;
    /// Inserts or replaces the ACME certificate for `domain`.
    async fn upsert_certificate(&self, cert: &StoredAcmeCertificate) -> Result<(), TlsError>;
    /// Soft-deletes any ACME certificate for `domain`.
    async fn delete_certificate(&self, domain: &str) -> Result<(), TlsError>;
}

/// The account key record's `certificate`, as Node wrote it (`persistAcmeAccountKeyToDatabase`).
pub const ACME_ACCOUNT_KEY_RECORD_CERTIFICATE: &str = "ACME_ACCOUNT_KEY";

/// The installation's account key: the oldest live account key record that holds one, as Node
/// read it (`readPersistedAcmeAccountKeyFromDatabase`, `createdAt` ascending).
const ACCOUNT_KEY_SQL: &str = r#"SELECT "certificateKey" FROM "AcmeCertificate"
    WHERE "domain" = $1 AND "deletedAt" IS NULL AND "certificateKey" <> ''
    ORDER BY "createdAt" ASC, "_id" ASC LIMIT 1"#;

/// The account key record Node made: never expiring (`ACME_ACCOUNT_KEY_SENTINEL_EXPIRES_AT`),
/// so no sweep of expired certificates removes it.
const CREATE_ACCOUNT_KEY_SQL: &str = r#"INSERT INTO "AcmeCertificate"
    ("_id", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt",
     "version", "createdAt", "updatedAt")
    VALUES ($1, $2, $3, $4, $5, TIMESTAMPTZ '9999-12-31 23:59:59+00', 1, $5, $5)"#;

/// The advisory lock the processes that make the account key record take in turn, so the
/// installation keeps one key however many of them order at once.
const ACCOUNT_KEY_LOCK: i64 = 0x6f75_6163_6d65_6b79;

/// PostgreSQL-backed [`AcmeStorage`] reading/writing `"AcmeCertificate"` and `"AcmeChallenge"`.
///
/// `"AcmeCertificate"."certificateKey"` is kept encrypted at rest with `ENCRYPTION_SECRET`, as
/// Node's `DatabaseService` kept it (`encrypted: true`): the issued certificates' private keys
/// and the account key alike. A key stored before it was kept encrypted reads as itself.
#[derive(Debug, Clone)]
pub struct PgAcmeStorage {
    pool: PgPool,
    secrets: EncryptionSecrets,
}

impl PgAcmeStorage {
    /// Creates a new PostgreSQL ACME storage backed by `pool`, its private keys encrypted with
    /// `secrets` (`ENCRYPTION_SECRET`, and `ENCRYPTION_SECRET_PREVIOUS` during a rotation).
    pub fn new(pool: PgPool, secrets: EncryptionSecrets) -> Self {
        Self { pool, secrets }
    }

    /// The installation's account key as it was stored, decrypted.
    fn open_account_key(&self, stored: String) -> Result<String, TlsError> {
        self.secrets
            .decrypt(Some(stored))
            .map_err(|_| TlsError::Acme(ACCOUNT_KEY_UNDECRYPTABLE_MESSAGE.to_string()))?
            .ok_or_else(|| TlsError::Acme(ACCOUNT_KEY_UNREADABLE_MESSAGE.to_string()))
    }
}

/// The account key OneUptime keeps cannot be decrypted (`AcmeCertificate`'s account key record).
pub const ACCOUNT_KEY_UNDECRYPTABLE_MESSAGE: &str = "The Let's Encrypt account key OneUptime keeps in its database cannot be decrypted with ENCRYPTION_SECRET (nor ENCRYPTION_SECRET_PREVIOUS). OneUptime keeps it as it is rather than make a new one, so this installation keeps its Let's Encrypt account: set ENCRYPTION_SECRET back to the secret it was stored with, or set LETS_ENCRYPT_ACCOUNT_KEY.";

/// The account key OneUptime keeps is no private key it can sign with.
pub const ACCOUNT_KEY_UNREADABLE_MESSAGE: &str = "The Let's Encrypt account key OneUptime keeps in its database is not an RSA, P-256 or P-384 private key. OneUptime keeps it as it is rather than make a new one, so this installation keeps its Let's Encrypt account: set LETS_ENCRYPT_ACCOUNT_KEY to the account's key.";

#[async_trait]
impl AcmeStorage for PgAcmeStorage {
    async fn load_account_key(&self) -> Result<Option<String>, TlsError> {
        let stored: Option<String> = sqlx::query_scalar(ACCOUNT_KEY_SQL)
            .bind(ACME_ACCOUNT_KEY_RECORD_DOMAIN)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| TlsError::Acme(format!("failed to load ACME account key: {e}")))?;
        stored
            .map(|stored| self.open_account_key(stored))
            .transpose()
    }

    async fn create_account_key(&self, key_pem: &str) -> Result<String, TlsError> {
        let failed =
            |what: &'static str| move |e: sqlx::Error| TlsError::Acme(format!("{what}: {e}"));
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(failed("failed to store ACME account key"))?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(ACCOUNT_KEY_LOCK)
            .execute(&mut *tx)
            .await
            .map_err(failed("failed to store ACME account key"))?;
        let stored: Option<String> = sqlx::query_scalar(ACCOUNT_KEY_SQL)
            .bind(ACME_ACCOUNT_KEY_RECORD_DOMAIN)
            .fetch_optional(&mut *tx)
            .await
            .map_err(failed("failed to check ACME account key"))?;
        if let Some(stored) = stored {
            tx.commit()
                .await
                .map_err(failed("failed to check ACME account key"))?;
            return self.open_account_key(stored);
        }
        sqlx::query(CREATE_ACCOUNT_KEY_SQL)
            .bind(Uuid::new_v4())
            .bind(ACME_ACCOUNT_KEY_RECORD_DOMAIN)
            .bind(ACME_ACCOUNT_KEY_RECORD_CERTIFICATE)
            .bind(self.secrets.encrypt(key_pem))
            .bind(Utc::now())
            .execute(&mut *tx)
            .await
            .map_err(failed("failed to insert ACME account key"))?;
        tx.commit()
            .await
            .map_err(failed("failed to insert ACME account key"))?;
        Ok(key_pem.to_string())
    }

    async fn save_http01_challenge(
        &self,
        domain: &str,
        token: &str,
        key_authorization: &str,
    ) -> Result<(), TlsError> {
        let now = Utc::now();
        sqlx::query(r#"DELETE FROM "AcmeChallenge" WHERE "token" = $1"#)
            .bind(token)
            .execute(&self.pool)
            .await
            .map_err(|e| TlsError::Acme(format!("failed to clear prior ACME challenge: {e}")))?;

        sqlx::query(
            r#"INSERT INTO "AcmeChallenge"
               ("_id", "domain", "token", "challenge", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 1, $5, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(normalize_hostname(domain))
        .bind(token)
        .bind(key_authorization)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| TlsError::Acme(format!("failed to store ACME HTTP-01 challenge: {e}")))?;
        Ok(())
    }

    async fn delete_http01_challenge(&self, token: &str) -> Result<(), TlsError> {
        sqlx::query(r#"DELETE FROM "AcmeChallenge" WHERE "token" = $1"#)
            .bind(token)
            .execute(&self.pool)
            .await
            .map_err(|e| TlsError::Acme(format!("failed to delete ACME HTTP-01 challenge: {e}")))?;
        Ok(())
    }

    async fn get_certificate(
        &self,
        domain: &str,
    ) -> Result<Option<StoredAcmeCertificate>, TlsError> {
        let norm = normalize_hostname(domain);
        let row: Option<(String, String, String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "domain", "certificate", "certificateKey", "issuedAt", "expiresAt"
               FROM "AcmeCertificate"
               WHERE LOWER("domain") = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(&norm)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| TlsError::Acme(format!("failed to query ACME certificate: {e}")))?;

        let Some((domain, certificate_pem, stored_key, issued_at, expires_at)) = row else {
            return Ok(None);
        };
        // Whether to renew is read from the dates alone, as Node read it (its order selected no
        // key): a key no secret opens is replaced by the renewal's when it is due.
        let private_key_pem = match self.secrets.decrypt(Some(stored_key)) {
            Ok(key) => key.unwrap_or_default(),
            Err(_) => {
                tracing::warn!(
                    domain = %domain,
                    "the private key of this domain's Let's Encrypt certificate cannot be decrypted with ENCRYPTION_SECRET (nor ENCRYPTION_SECRET_PREVIOUS); its renewal replaces it when it is due"
                );
                String::new()
            }
        };
        Ok(Some(StoredAcmeCertificate {
            domain,
            certificate_pem,
            private_key_pem,
            issued_at,
            expires_at,
        }))
    }

    async fn upsert_certificate(&self, cert: &StoredAcmeCertificate) -> Result<(), TlsError> {
        let norm = normalize_hostname(&cert.domain);
        let now = Utc::now();
        let existing: Option<(Uuid,)> = sqlx::query_as(
            r#"SELECT "_id" FROM "AcmeCertificate"
               WHERE LOWER("domain") = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(&norm)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| TlsError::Acme(format!("failed to check existing ACME certificate: {e}")))?;

        // Stored encrypted, as Node's `DatabaseService` stored it on every order and renewal.
        let stored_key = self.secrets.encrypt(&cert.private_key_pem);
        if let Some((id,)) = existing {
            sqlx::query(
                r#"UPDATE "AcmeCertificate"
                   SET "domain" = $1, "certificate" = $2, "certificateKey" = $3,
                       "issuedAt" = $4, "expiresAt" = $5, "updatedAt" = $6, "version" = "version" + 1
                   WHERE "_id" = $7"#,
            )
            .bind(&norm)
            .bind(&cert.certificate_pem)
            .bind(&stored_key)
            .bind(cert.issued_at)
            .bind(cert.expires_at)
            .bind(now)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| TlsError::Acme(format!("failed to update ACME certificate: {e}")))?;
        } else {
            sqlx::query(
                r#"INSERT INTO "AcmeCertificate"
                   ("_id", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt",
                    "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, 1, $7, $7)"#,
            )
            .bind(Uuid::new_v4())
            .bind(&norm)
            .bind(&cert.certificate_pem)
            .bind(&stored_key)
            .bind(cert.issued_at)
            .bind(cert.expires_at)
            .bind(now)
            .execute(&self.pool)
            .await
            .map_err(|e| TlsError::Acme(format!("failed to insert ACME certificate: {e}")))?;
        }
        Ok(())
    }

    async fn delete_certificate(&self, domain: &str) -> Result<(), TlsError> {
        let norm = normalize_hostname(domain);
        sqlx::query(
            r#"UPDATE "AcmeCertificate" SET "deletedAt" = $1, "updatedAt" = $1
               WHERE LOWER("domain") = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(Utc::now())
        .bind(&norm)
        .execute(&self.pool)
        .await
        .map_err(|e| TlsError::Acme(format!("failed to delete ACME certificate: {e}")))?;
        Ok(())
    }
}

/// In-memory [`AcmeStorage`] for unit and integration tests.
#[derive(Debug, Default)]
pub struct InMemoryAcmeStorage {
    account_key: RwLock<Option<String>>,
    challenges: RwLock<HashMap<String, String>>,
    certificates: RwLock<HashMap<String, StoredAcmeCertificate>>,
}

impl InMemoryAcmeStorage {
    /// Creates an empty in-memory ACME storage.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads an HTTP-01 challenge token currently stored in memory (for tests).
    pub fn get_challenge(&self, token: &str) -> Option<String> {
        self.challenges.read().get(token).cloned()
    }
}

#[async_trait]
impl AcmeStorage for InMemoryAcmeStorage {
    async fn load_account_key(&self) -> Result<Option<String>, TlsError> {
        Ok(self.account_key.read().clone())
    }

    async fn create_account_key(&self, key_pem: &str) -> Result<String, TlsError> {
        Ok(self
            .account_key
            .write()
            .get_or_insert_with(|| key_pem.to_string())
            .clone())
    }

    async fn save_http01_challenge(
        &self,
        _domain: &str,
        token: &str,
        key_authorization: &str,
    ) -> Result<(), TlsError> {
        self.challenges
            .write()
            .insert(token.to_string(), key_authorization.to_string());
        Ok(())
    }

    async fn delete_http01_challenge(&self, token: &str) -> Result<(), TlsError> {
        self.challenges.write().remove(token);
        Ok(())
    }

    async fn get_certificate(
        &self,
        domain: &str,
    ) -> Result<Option<StoredAcmeCertificate>, TlsError> {
        Ok(self
            .certificates
            .read()
            .get(&normalize_hostname(domain))
            .cloned())
    }

    async fn upsert_certificate(&self, cert: &StoredAcmeCertificate) -> Result<(), TlsError> {
        self.certificates
            .write()
            .insert(normalize_hostname(&cert.domain), cert.clone());
        Ok(())
    }

    async fn delete_certificate(&self, domain: &str) -> Result<(), TlsError> {
        self.certificates
            .write()
            .remove(&normalize_hostname(domain));
        Ok(())
    }
}

// ============================================================================
// Pure-Rust RFC 2986 PKCS#10 DER CSR
// ============================================================================

fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 5);
    out.push(tag);
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xffff {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push((len & 0xff) as u8);
    } else {
        out.push(0x83);
        out.push((len >> 16) as u8);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
    }
    out.extend_from_slice(content);
    out
}

fn der_sequence(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for p in parts {
        body.extend_from_slice(p);
    }
    der_tlv(0x30, &body)
}

fn der_set(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for p in parts {
        body.extend_from_slice(p);
    }
    der_tlv(0x31, &body)
}

fn der_bit_string(bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(bytes.len() + 1);
    body.push(0x00);
    body.extend_from_slice(bytes);
    der_tlv(0x03, &body)
}

fn encode_pem(label: &str, der: &[u8]) -> String {
    let b64 = BASE64_STD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

/// Generates a fresh ECDSA P-256 PKCS#8 key pair and returns `(pkcs8_der, pkcs8_pem)`.
pub fn generate_p256_key_pair_pem() -> Result<(Vec<u8>, String), TlsError> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
        .map_err(|e| TlsError::Acme(format!("ECDSA P-256 key generation failed: {e}")))?;
    let der = pkcs8.as_ref().to_vec();
    let pem = encode_pem("PRIVATE KEY", &der);
    Ok((der, pem))
}

/// Generates a valid RFC 2986 PKCS#10 DER Certificate Signing Request for `domain` (including
/// Subject CN and `subjectAltName` `dNSName` extension), returning `(csr_der, cert_private_key_pem)`.
pub fn build_p256_csr_der(domain: &str) -> Result<(Vec<u8>, String), TlsError> {
    let clean_domain = normalize_hostname(domain);
    if clean_domain.is_empty() {
        return Err(TlsError::Acme(
            "cannot build CSR for empty domain".to_string(),
        ));
    }
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
        .map_err(|e| TlsError::Acme(format!("CSR key generation failed: {e}")))?;
    let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())
        .map_err(|e| TlsError::Acme(format!("CSR key load failed: {e}")))?;

    // Subject: CN = <domain>
    let cn_rdn = der_set(&[der_sequence(&[
        der_tlv(0x06, &[0x55, 0x04, 0x03]),
        der_tlv(0x0c, clean_domain.as_bytes()),
    ])]);
    let subject = der_sequence(&[cn_rdn]);

    // SubjectPublicKeyInfo: id-ecPublicKey (1.2.840.10045.2.1) + prime256v1 (1.2.840.10045.3.1.7)
    let spki_alg = der_sequence(&[
        der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]),
        der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07]),
    ]);
    let spki = der_sequence(&[spki_alg, der_bit_string(key_pair.public_key().as_ref())]);

    // Attributes [0]: extensionRequest (1.2.840.113549.1.9.14) -> subjectAltName (2.5.29.17) -> dNSName [2]
    let san_seq = der_sequence(&[der_tlv(0x82, clean_domain.as_bytes())]);
    let san_ext = der_sequence(&[der_tlv(0x06, &[0x55, 0x1d, 0x11]), der_tlv(0x04, &san_seq)]);
    let ext_req_attr = der_sequence(&[
        der_tlv(
            0x06,
            &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x0e],
        ),
        der_set(&[der_sequence(&[san_ext])]),
    ]);
    let attributes = der_tlv(0xa0, &ext_req_attr);

    let cri = der_sequence(&[der_tlv(0x02, &[0x00]), subject, spki, attributes]);

    // ecdsa-with-SHA256: 1.2.840.10045.4.3.2
    let sig_alg = der_sequence(&[der_tlv(
        0x06,
        &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02],
    )]);
    let sig = key_pair
        .sign(&rng, &cri)
        .map_err(|e| TlsError::Acme(format!("CSR signing failed: {e}")))?;

    let csr_der = der_sequence(&[cri, sig_alg, der_bit_string(sig.as_ref())]);
    let key_pem = encode_pem("PRIVATE KEY", pkcs8.as_ref());
    Ok((csr_der, key_pem))
}

// ============================================================================
// ACME Account Key: RSA (RS256), ECDSA P-256 (ES256) or P-384 (ES384)
// ============================================================================

/// `LETS_ENCRYPT_ACCOUNT_KEY` holds no private key the ACME client can sign with.
pub const ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE: &str = "LETS_ENCRYPT_ACCOUNT_KEY is not an RSA, P-256 or P-384 private key: set it to a private key made with openssl, encoded in base64.";

/// Base64 read as leniently as Node's `Buffer.from(value, "base64")`: with padding or without,
/// and the bits a last character leaves over ignored.
const NODE_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// The PEM of an ACME account key as Node read it from `LETS_ENCRYPT_ACCOUNT_KEY` or from the
/// account key record (`decodeStoredAccountKeyToBase64`, then `orderAndStoreCertificate`): the
/// PEM itself, or the PEM encoded in base64 (`Buffer.from(value, "base64").toString()`), each with
/// the `\n`s written in it made line breaks. `None` when `value` is blank.
pub fn decode_account_key(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let pem = if trimmed.contains("-----BEGIN") {
        trimmed.to_string()
    } else {
        String::from_utf8_lossy(&decode_base64_as_node(trimmed)).into_owned()
    };
    Some(pem.replace("\\n", "\n"))
}

/// The bytes Node's `Buffer.from(value, "base64")` reads from `value`: the characters of either
/// base64 alphabet before the first `=`, anything else (line breaks, spaces) skipped.
fn decode_base64_as_node(value: &str) -> Vec<u8> {
    let mut digits: String = value
        .chars()
        .take_while(|c| *c != '=')
        .filter_map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '+' | '/' => Some(c),
            '-' => Some('+'),
            '_' => Some('/'),
            _ => None,
        })
        .collect();
    // A last character alone holds no whole byte, and Node reads none from it.
    if digits.len() % 4 == 1 {
        digits.pop();
    }
    NODE_BASE64.decode(digits.as_bytes()).unwrap_or_default()
}

/// A curve Let's Encrypt takes an ACME account key on: the key's signing algorithm, the curve's
/// JWK name, the JWS algorithm it signs with, and the length of each coordinate of its points.
#[derive(Clone, Copy)]
struct AccountKeyCurve {
    signing: &'static EcdsaSigningAlgorithm,
    crv: &'static str,
    alg: &'static str,
    coordinate_len: usize,
}

/// Every curve Let's Encrypt takes an account key on, as acme-client signed with each.
const ACCOUNT_KEY_CURVES: [AccountKeyCurve; 2] = [
    AccountKeyCurve {
        signing: &ECDSA_P256_SHA256_FIXED_SIGNING,
        crv: "P-256",
        alg: "ES256",
        coordinate_len: 32,
    },
    AccountKeyCurve {
        signing: &ECDSA_P384_SHA384_FIXED_SIGNING,
        crv: "P-384",
        alg: "ES384",
        coordinate_len: 48,
    },
];

/// The private key an ACME account's requests are signed with.
enum AccountKeySigner {
    /// An elliptic-curve key (`ES256`, `ES384`).
    Ecdsa(EcdsaKeyPair),
    /// An RSA key (`RS256`: RSASSA-PKCS1-v1_5 with SHA-256), as acme-client's
    /// `createPrivateKey` made them for Node.
    Rsa(RsaKeyPair),
}

/// An ACME account key: the key its requests are signed with, the JWS algorithm they are signed
/// with, and its public JWK with that JWK's RFC 7638 thumbprint.
struct AcmeAccountKey {
    signer: AccountKeySigner,
    alg: &'static str,
    jwk_value: serde_json::Value,
    canonical_jwk_json: String,
    thumbprint: String,
}

impl AcmeAccountKey {
    /// The account key `pem` holds: an RSA key (PKCS#1 `RSA PRIVATE KEY`, or PKCS#8
    /// `PRIVATE KEY`) or an elliptic-curve key on P-256 or P-384 (SEC1 `EC PRIVATE KEY`, or
    /// PKCS#8), as openssl makes them.
    fn from_pem(pem: &str) -> Result<Self, TlsError> {
        for (label, der) in parse_pem_blocks(pem) {
            match label.as_str() {
                "PRIVATE KEY" => return Self::from_pkcs8_der(&der?),
                "RSA PRIVATE KEY" => {
                    let key_pair = RsaKeyPair::from_der(&der?).map_err(|e| {
                        TlsError::Acme(format!("invalid RSA ACME account key: {e}"))
                    })?;
                    return Self::from_rsa(key_pair);
                }
                "EC PRIVATE KEY" => return Self::from_ec_der(&der?),
                // Such as the `EC PARAMETERS` `openssl ecparam -genkey` writes before its key.
                _ => {}
            }
        }
        Err(TlsError::Acme(
            "ACME account key PEM holds no PRIVATE KEY, RSA PRIVATE KEY or EC PRIVATE KEY block"
                .to_string(),
        ))
    }

    fn from_pkcs8_der(der: &[u8]) -> Result<Self, TlsError> {
        match RsaKeyPair::from_pkcs8(der) {
            Ok(key_pair) => Self::from_rsa(key_pair),
            Err(_) => Self::from_ec_der(der),
        }
    }

    /// An elliptic-curve key in PKCS#8 or SEC1 DER, on the first curve that takes it.
    fn from_ec_der(der: &[u8]) -> Result<Self, TlsError> {
        let (curve, key_pair) = ACCOUNT_KEY_CURVES
            .into_iter()
            .find_map(|curve| {
                EcdsaKeyPair::from_private_key_der(curve.signing, der)
                    .ok()
                    .map(|key_pair| (curve, key_pair))
            })
            .ok_or_else(|| {
                TlsError::Acme(
                    "ACME account key is neither RSA nor elliptic-curve on P-256 or P-384"
                        .to_string(),
                )
            })?;
        let point = key_pair.public_key().as_ref();
        let len = curve.coordinate_len;
        if point.len() != 1 + 2 * len || point[0] != 0x04 {
            return Err(TlsError::Acme(format!(
                "ACME account public key is not an uncompressed {} point",
                curve.crv
            )));
        }
        let x = BASE64_URL.encode(&point[1..=len]);
        let y = BASE64_URL.encode(&point[1 + len..]);
        // RFC 7638 canonical JWK JSON (exact lexicographical key order, zero whitespace).
        let canonical_jwk_json = format!(
            r#"{{"crv":"{}","kty":"EC","x":"{x}","y":"{y}"}}"#,
            curve.crv
        );
        Self::with_jwk(
            AccountKeySigner::Ecdsa(key_pair),
            curve.alg,
            canonical_jwk_json,
        )
    }

    fn from_rsa(key_pair: RsaKeyPair) -> Result<Self, TlsError> {
        let canonical_jwk_json = rsa_canonical_jwk(key_pair.public_key().as_ref())?;
        Self::with_jwk(AccountKeySigner::Rsa(key_pair), "RS256", canonical_jwk_json)
    }

    fn with_jwk(
        signer: AccountKeySigner,
        alg: &'static str,
        canonical_jwk_json: String,
    ) -> Result<Self, TlsError> {
        let jwk_value = serde_json::from_str(&canonical_jwk_json)
            .map_err(|e| TlsError::Acme(format!("invalid ACME account JWK: {e}")))?;
        let thumbprint = jwk_thumbprint(&canonical_jwk_json);
        Ok(Self {
            signer,
            alg,
            jwk_value,
            canonical_jwk_json,
            thumbprint,
        })
    }

    /// The JWS signature of `signing_input`: `r || s` for an elliptic-curve key, the RSASSA-PKCS1-v1_5
    /// signature for an RSA key (RFC 7518 3.3, 3.4).
    fn sign(&self, signing_input: &[u8]) -> Result<Vec<u8>, TlsError> {
        let rng = SystemRandom::new();
        let failed = |e: Unspecified| TlsError::Acme(format!("ACME JWS signing failed: {e}"));
        match &self.signer {
            AccountKeySigner::Ecdsa(key_pair) => key_pair
                .sign(&rng, signing_input)
                .map(|signature| signature.as_ref().to_vec())
                .map_err(failed),
            AccountKeySigner::Rsa(key_pair) => {
                let mut signature = vec![0u8; key_pair.public_modulus_len()];
                key_pair
                    .sign(&RSA_PKCS1_SHA256, &rng, signing_input, &mut signature)
                    .map_err(failed)?;
                Ok(signature)
            }
        }
    }

    fn sign_jws(
        &self,
        url: &str,
        nonce: &str,
        kid: Option<&str>,
        payload: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, TlsError> {
        let protected = match kid {
            Some(kid_url) => serde_json::json!({
                "alg": self.alg,
                "kid": kid_url,
                "nonce": nonce,
                "url": url
            }),
            None => serde_json::json!({
                "alg": self.alg,
                "jwk": self.jwk_value,
                "nonce": nonce,
                "url": url
            }),
        };
        let protected_b64 = BASE64_URL.encode(protected.to_string().as_bytes());
        let payload_b64 = match payload {
            Some(val) => BASE64_URL.encode(val.to_string().as_bytes()),
            None => String::new(), // POST-as-GET (RFC 8555 Section 6.3)
        };
        let signing_input = format!("{protected_b64}.{payload_b64}");
        let signature_b64 = BASE64_URL.encode(self.sign(signing_input.as_bytes())?);
        Ok(serde_json::json!({
            "protected": protected_b64,
            "payload": payload_b64,
            "signature": signature_b64
        }))
    }

    fn build_eab_jws_for_url(
        &self,
        new_account_url: &str,
        kid: &str,
        hmac_b64: &str,
    ) -> Result<serde_json::Value, TlsError> {
        let key_bytes = BASE64_URL
            .decode(hmac_b64.as_bytes())
            .map_err(|e| TlsError::Acme(format!("invalid ACME_EAB_HMAC_KEY base64url: {e}")))?;
        let protected = serde_json::json!({
            "alg": "HS256",
            "kid": kid,
            "url": new_account_url
        });
        let protected_b64 = BASE64_URL.encode(protected.to_string().as_bytes());
        let payload_b64 = BASE64_URL.encode(self.canonical_jwk_json.as_bytes());
        let signing_input = format!("{protected_b64}.{payload_b64}");
        let mut mac = Hmac::<Sha256>::new_from_slice(&key_bytes)
            .map_err(|e| TlsError::Acme(format!("EAB HMAC error: {e}")))?;
        mac.update(signing_input.as_bytes());
        let signature_b64 = BASE64_URL.encode(mac.finalize().into_bytes());
        Ok(serde_json::json!({
            "protected": protected_b64,
            "payload": payload_b64,
            "signature": signature_b64
        }))
    }
}

/// The RFC 7638 canonical JWK of an RSA public key (`{"e":..,"kty":"RSA","n":..}`, members in
/// that order, no whitespace), from its PKCS#1 DER (`RSAPublicKey ::= SEQUENCE { modulus INTEGER,
/// publicExponent INTEGER }`): each integer base64url-encoded without the leading zero bytes DER
/// writes before a positive integer whose high bit is set (RFC 7518 6.3.1).
fn rsa_canonical_jwk(public_key_der: &[u8]) -> Result<String, TlsError> {
    let not_rsa = || TlsError::Acme("ACME account public key is not a PKCS#1 RSA key".to_string());
    let (0x30, body, _) = read_der_tlv(public_key_der)? else {
        return Err(not_rsa());
    };
    let (0x02, modulus, rest) = read_der_tlv(body)? else {
        return Err(not_rsa());
    };
    let (0x02, exponent, _) = read_der_tlv(rest)? else {
        return Err(not_rsa());
    };
    let unsigned = |integer: &[u8]| {
        let start = integer
            .iter()
            .position(|byte| *byte != 0)
            .unwrap_or(integer.len());
        BASE64_URL.encode(&integer[start..])
    };
    Ok(format!(
        r#"{{"e":"{}","kty":"RSA","n":"{}"}}"#,
        unsigned(exponent),
        unsigned(modulus)
    ))
}

/// A JWK's RFC 7638 thumbprint: the SHA-256 of its canonical JSON, base64url-encoded.
fn jwk_thumbprint(canonical_jwk_json: &str) -> String {
    BASE64_URL.encode(Sha256::digest(canonical_jwk_json.as_bytes()))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AcmeDirectory {
    new_nonce: String,
    new_account: String,
    new_order: String,
}

#[derive(Debug, Deserialize)]
struct AcmeOrderResponse {
    status: String,
    #[serde(default)]
    authorizations: Vec<String>,
    finalize: String,
    #[serde(default)]
    certificate: Option<String>,
    #[serde(default)]
    error: Option<AcmeProblemDetails>,
}

#[derive(Debug, Deserialize)]
struct AcmeChallengeObject {
    #[serde(rename = "type")]
    challenge_type: String,
    url: String,
    token: String,
    #[serde(default)]
    error: Option<AcmeProblemDetails>,
}

#[derive(Debug, Deserialize)]
struct AcmeAuthorizationResponse {
    status: String,
    #[serde(default)]
    challenges: Vec<AcmeChallengeObject>,
}

/// Tuning options for [`AcmeOrderExecutor`].
#[derive(Debug, Clone)]
pub struct AcmeOrderOptions {
    /// Poll interval when waiting for authorization or order finalization.
    pub poll_interval: Duration,
    /// Maximum polling attempts per authorization or finalization step.
    pub max_poll_attempts: usize,
    /// Whether this order is for the installation's primary `HOST` (affects error classification).
    pub is_primary_host: bool,
    /// Human-readable CA name for error messages (default `"Let's Encrypt"` or directory host).
    pub authority_name: Option<String>,
}

impl Default for AcmeOrderOptions {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(2),
            max_poll_attempts: 45,
            is_primary_host: false,
            authority_name: None,
        }
    }
}

/// Result of `ensure_certificate_for_domain`: whether the existing certificate is still fresh,
/// newly issued, or renewed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnsureCertificateOutcome {
    /// Existing stored certificate is valid and outside its proportional renewal window.
    StillValid(StoredAcmeCertificate),
    /// First certificate issued for this domain and persisted in storage.
    Issued(StoredAcmeCertificate),
    /// Existing certificate entered its renewal window (or was force-reissued) and was replaced.
    Renewed(StoredAcmeCertificate),
}

impl EnsureCertificateOutcome {
    /// Returns the active [`StoredAcmeCertificate`] regardless of outcome variant.
    pub fn certificate(&self) -> &StoredAcmeCertificate {
        match self {
            Self::StillValid(c) | Self::Issued(c) | Self::Renewed(c) => c,
        }
    }
}

/// Error returned by [`AcmeOrderExecutor`] carrying optional classified RFC 7807 details.
#[derive(Debug, thiserror::Error)]
pub enum AcmeOrderError {
    /// ACME CA returned an RFC 7807 problem details error, classified with real reason.
    #[error("{classified_reason}")]
    CaProblem {
        /// Human-readable classified reason.
        classified_reason: String,
        /// Full structured classification.
        classified: Box<ClassifiedCertificateError>,
    },
    /// Transport, storage, or cryptographic error.
    #[error(transparent)]
    Tls(#[from] TlsError),
}

impl AcmeOrderError {
    /// Returns the real human-readable failure message suitable for logs, UI, and owner emails.
    pub fn real_reason(&self) -> String {
        match self {
            Self::CaProblem {
                classified_reason, ..
            } => classified_reason.clone(),
            Self::Tls(e) => e.to_string(),
        }
    }

    /// Returns the structured classification if this failure came from an RFC 7807 ACME problem.
    pub fn classified(&self) -> Option<&ClassifiedCertificateError> {
        match self {
            Self::CaProblem { classified, .. } => Some(classified.as_ref()),
            Self::Tls(_) => None,
        }
    }
}

/// Real RFC 8555 ACME v2 order and renewal executor.
pub struct AcmeOrderExecutor {
    config: AcmeConfig,
    http: reqwest::Client,
    challenges: AcmeChallengeStore,
    dns_provider: Option<Arc<dyn Dns01Provider>>,
    /// The PEM of `LETS_ENCRYPT_ACCOUNT_KEY`'s key, when it is set.
    account_key_override: Option<String>,
}

impl fmt::Debug for AcmeOrderExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcmeOrderExecutor")
            .field("directory_url", &self.config.directory_url)
            .field("dns_provider", &self.dns_provider)
            .field(
                "account_key",
                &self.account_key_override.as_ref().map(|_| "[REDACTED]"),
            )
            .finish_non_exhaustive()
    }
}

impl AcmeOrderExecutor {
    /// Creates a production executor validating `config` (HTTPS directory URL, complete EAB).
    pub fn new(
        config: AcmeConfig,
        challenges: AcmeChallengeStore,
        dns_provider: Option<Arc<dyn Dns01Provider>>,
    ) -> Result<Self, TlsError> {
        config.validate()?;
        let http = trusting_process_roots(reqwest::Client::builder())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| TlsError::Acme(format!("ACME HTTP client setup failed: {e}")))?;
        Ok(Self {
            config,
            http,
            challenges,
            dns_provider,
            account_key_override: None,
        })
    }

    /// Creates an executor with a custom `reqwest::Client` (e.g. for local mock ACME / Pebble
    /// tests with custom root CAs or loopback HTTP).
    pub fn with_custom_client(
        config: AcmeConfig,
        http: reqwest::Client,
        challenges: AcmeChallengeStore,
        dns_provider: Option<Arc<dyn Dns01Provider>>,
    ) -> Self {
        Self {
            config,
            http,
            challenges,
            dns_provider,
            account_key_override: None,
        }
    }

    /// Signs every order with the account key `LETS_ENCRYPT_ACCOUNT_KEY` gives, as Node did, in
    /// place of the one OneUptime keeps in its database. `value` is the setting as it is set: a
    /// private key's PEM encoded in base64, as `config.example.env` documents it, or the PEM
    /// itself ([`decode_account_key`]). Blank or `None` keeps to the stored key.
    ///
    /// # Errors
    /// When `value` holds no RSA, P-256 or P-384 private key
    /// ([`ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE`]): no order could be signed with it.
    pub fn with_account_key_setting(mut self, value: Option<&str>) -> Result<Self, TlsError> {
        let pem = value.and_then(decode_account_key);
        if let Some(pem) = pem.as_deref() {
            AcmeAccountKey::from_pem(pem)
                .map_err(|_| TlsError::Acme(ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE.to_string()))?;
        }
        self.account_key_override = pem;
        Ok(self)
    }

    fn authority_name(&self, options: &AcmeOrderOptions) -> String {
        if let Some(ref custom) = options.authority_name {
            return custom.clone();
        }
        if self.config.uses_lets_encrypt_budget() {
            return "Let's Encrypt".to_string();
        }
        url::Url::parse(&self.config.directory_url)
            .ok()
            .and_then(|u| u.host_str().map(ToString::to_string))
            .unwrap_or_else(|| "the ACME certificate authority".to_string())
    }

    /// Ensures `domain` has a valid, non-expiring certificate in `storage` at timestamp `now`.
    ///
    /// - If a stored certificate exists, is valid, is not within its proportional `renewal_lead`,
    ///   and `force_reissue` is `false`, returns [`EnsureCertificateOutcome::StillValid`] without
    ///   contacting the ACME directory.
    /// - Otherwise orders a fresh certificate via RFC 8555, validates it against the generated
    ///   private key, persists it in `storage`, and returns `Issued` or `Renewed`.
    pub async fn ensure_certificate_for_domain(
        &self,
        domain: &str,
        storage: &dyn AcmeStorage,
        renewal_lead: ChronoDuration,
        force_reissue: bool,
        now: DateTime<Utc>,
        options: &AcmeOrderOptions,
    ) -> Result<EnsureCertificateOutcome, AcmeOrderError> {
        let norm = normalize_hostname(domain);
        let existing = storage.get_certificate(&norm).await?;
        if let Some(cert) = existing.as_ref() {
            if !force_reissue
                && !certificate_needs_renewal(
                    Some(cert.issued_at),
                    cert.expires_at,
                    renewal_lead,
                    now,
                )
            {
                return Ok(EnsureCertificateOutcome::StillValid(cert.clone()));
            }
        }
        let issued = self.issue_certificate(&norm, storage, options).await?;
        if existing.is_some() {
            Ok(EnsureCertificateOutcome::Renewed(issued))
        } else {
            Ok(EnsureCertificateOutcome::Issued(issued))
        }
    }

    /// Executes a complete RFC 8555 ACME v2 certificate issuance flow for `domain` and stores
    /// the resulting certificate and key in `storage`.
    pub async fn issue_certificate(
        &self,
        domain: &str,
        storage: &dyn AcmeStorage,
        options: &AcmeOrderOptions,
    ) -> Result<StoredAcmeCertificate, AcmeOrderError> {
        let norm_domain = normalize_hostname(domain);
        if norm_domain.is_empty() {
            return Err(AcmeOrderError::Tls(TlsError::Acme(
                "ACME domain cannot be empty".to_string(),
            )));
        }
        let authority = self.authority_name(options);

        // 1. Fetch ACME directory
        let dir_resp = self
            .http
            .get(&self.config.directory_url)
            .send()
            .await
            .map_err(|e| {
                TlsError::Acme(format!(
                    "failed to reach ACME directory {}: {e}",
                    self.config.directory_url
                ))
            })?;
        if !dir_resp.status().is_success() {
            return Err(self
                .handle_http_error(dir_resp, &norm_domain, &authority, options)
                .await);
        }
        let directory: AcmeDirectory = dir_resp
            .json()
            .await
            .map_err(|e| TlsError::Acme(format!("invalid ACME directory JSON: {e}")))?;

        // 2. The account key: LETS_ENCRYPT_ACCOUNT_KEY's, or the one stored (made once)
        let account_key = self.load_or_create_account_key(storage).await?;

        // 3. Obtain initial anti-replay nonce
        let mut nonce = self.fetch_nonce(&directory.new_nonce).await?;

        // 4. Register or look up ACME account (with optional RFC 8555 EAB signed over directory.new_account)
        let mut account_payload = serde_json::json!({
            "termsOfServiceAgreed": true
        });
        if let Some(ref email) = self
            .config
            .contact_email
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let mailto = if email.starts_with("mailto:") {
                email.to_string()
            } else {
                format!("mailto:{}", email.trim())
            };
            account_payload["contact"] = serde_json::json!([mailto]);
        }
        if let (Some(kid), Some(hmac_b64)) = (
            self.config
                .eab_kid
                .as_deref()
                .filter(|s| !s.trim().is_empty()),
            self.config
                .eab_hmac_key
                .as_deref()
                .filter(|s| !s.trim().is_empty()),
        ) {
            let eab = account_key.build_eab_jws_for_url(&directory.new_account, kid, hmac_b64)?;
            account_payload["externalAccountBinding"] = eab;
        }
        let acc_resp = self
            .signed_post(
                &directory.new_account,
                &directory.new_nonce,
                &account_key,
                None,
                Some(&account_payload),
                &mut nonce,
                &norm_domain,
                &authority,
                options,
            )
            .await?;
        let account_kid = acc_resp
            .headers()
            .get(http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string)
            .ok_or_else(|| {
                TlsError::Acme("ACME newAccount response missing Location account URL".to_string())
            })?;

        // 5. Create new order for `norm_domain`
        let order_payload = serde_json::json!({
            "identifiers": [{ "type": "dns", "value": norm_domain }]
        });
        let order_resp = self
            .signed_post(
                &directory.new_order,
                &directory.new_nonce,
                &account_key,
                Some(&account_kid),
                Some(&order_payload),
                &mut nonce,
                &norm_domain,
                &authority,
                options,
            )
            .await?;
        let order_url = order_resp
            .headers()
            .get(http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        let mut order: AcmeOrderResponse = order_resp
            .json()
            .await
            .map_err(|e| TlsError::Acme(format!("invalid ACME newOrder JSON: {e}")))?;

        // 6. Complete every authorization via DNS-01 (when configured) or HTTP-01
        for authz_url in &order.authorizations {
            self.fulfill_authorization(
                authz_url,
                &directory.new_nonce,
                &account_key,
                &account_kid,
                &mut nonce,
                &norm_domain,
                &authority,
                storage,
                options,
            )
            .await?;
        }

        // 7. Generate PKCS#10 DER CSR + fresh P-256 domain key & finalize order
        let (csr_der, cert_key_pem) = build_p256_csr_der(&norm_domain)?;
        let finalize_payload = serde_json::json!({
            "csr": BASE64_URL.encode(&csr_der)
        });
        let fin_resp = self
            .signed_post(
                &order.finalize,
                &directory.new_nonce,
                &account_key,
                Some(&account_kid),
                Some(&finalize_payload),
                &mut nonce,
                &norm_domain,
                &authority,
                options,
            )
            .await?;
        order = fin_resp
            .json()
            .await
            .map_err(|e| TlsError::Acme(format!("invalid ACME finalize JSON: {e}")))?;

        // 8. Poll order URL until `valid` and certificate URL is ready
        let poll_url = order_url.unwrap_or_else(|| order.finalize.clone());
        let mut attempts = 0usize;
        while order.status != "valid" || order.certificate.is_none() {
            if order.status == "invalid" {
                let problem = order.error.unwrap_or_else(|| AcmeProblemDetails {
                    problem_type: "urn:ietf:params:acme:error:orderNotReady".to_string(),
                    detail: "ACME order became invalid during finalization.".to_string(),
                    status: Some(403),
                    subproblems: Vec::new(),
                });
                return Err(self.ca_problem_error(
                    &problem,
                    &norm_domain,
                    &authority,
                    options,
                    None,
                ));
            }
            attempts += 1;
            if attempts > options.max_poll_attempts {
                return Err(AcmeOrderError::Tls(TlsError::Acme(format!(
                    "timed out waiting for ACME order for {norm_domain} to become valid (last status: {})",
                    order.status
                ))));
            }
            tokio::time::sleep(options.poll_interval).await;
            let poll_resp = self
                .signed_post(
                    &poll_url,
                    &directory.new_nonce,
                    &account_key,
                    Some(&account_kid),
                    None,
                    &mut nonce,
                    &norm_domain,
                    &authority,
                    options,
                )
                .await?;
            order = poll_resp
                .json()
                .await
                .map_err(|e| TlsError::Acme(format!("invalid ACME order poll JSON: {e}")))?;
        }

        // 9. Download issued PEM certificate chain via POST-as-GET
        let cert_url = order.certificate.ok_or_else(|| {
            TlsError::Acme("ACME order became valid without certificate URL".to_string())
        })?;
        let cert_resp = self
            .signed_post(
                &cert_url,
                &directory.new_nonce,
                &account_key,
                Some(&account_kid),
                None,
                &mut nonce,
                &norm_domain,
                &authority,
                options,
            )
            .await?;
        let cert_pem = cert_resp
            .text()
            .await
            .map_err(|e| TlsError::Acme(format!("failed to read issued certificate PEM: {e}")))?;

        // 10. Parse leaf X.509 validity and verify key matches leaf before persisting
        let leaf_der = parse_pem_blocks(&cert_pem)
            .into_iter()
            .find_map(|(label, res)| (label == "CERTIFICATE").then_some(res))
            .ok_or_else(|| {
                TlsError::Acme("ACME server returned PEM without a CERTIFICATE block".to_string())
            })??;
        let leaf_info = parse_x509_der(&leaf_der)?;
        compile_certified_key(&cert_pem, &cert_key_pem)?;

        let stored = StoredAcmeCertificate {
            domain: norm_domain,
            certificate_pem: cert_pem.trim().to_string(),
            private_key_pem: cert_key_pem,
            issued_at: leaf_info.not_before,
            expires_at: leaf_info.not_after,
        };
        storage.upsert_certificate(&stored).await?;
        Ok(stored)
    }

    /// The account key this order is signed with, as Node chose it
    /// (`getOrCreateAcmeAccountKeyInBase64`): `LETS_ENCRYPT_ACCOUNT_KEY`'s when it is set, else the
    /// one `storage` keeps, else a new one, stored once. A stored key this client cannot use fails
    /// the order and stays as it is: replacing it would lose the installation's ACME account.
    async fn load_or_create_account_key(
        &self,
        storage: &dyn AcmeStorage,
    ) -> Result<AcmeAccountKey, TlsError> {
        if let Some(ref pem) = self.account_key_override {
            return AcmeAccountKey::from_pem(pem)
                .map_err(|_| TlsError::Acme(ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE.to_string()));
        }
        let stored = match storage.load_account_key().await? {
            Some(stored) => stored,
            None => {
                let (_, pem) = generate_p256_key_pair_pem()?;
                storage.create_account_key(&pem).await?
            }
        };
        decode_account_key(&stored)
            .and_then(|pem| AcmeAccountKey::from_pem(&pem).ok())
            .ok_or_else(|| TlsError::Acme(ACCOUNT_KEY_UNREADABLE_MESSAGE.to_string()))
    }

    async fn fetch_nonce(&self, new_nonce_url: &str) -> Result<String, TlsError> {
        let resp = self
            .http
            .head(new_nonce_url)
            .send()
            .await
            .map_err(|e| TlsError::Acme(format!("ACME newNonce request failed: {e}")))?;
        extract_replay_nonce(&resp).ok_or_else(|| {
            TlsError::Acme("ACME newNonce response missing Replay-Nonce".to_string())
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn signed_post(
        &self,
        url: &str,
        new_nonce_url: &str,
        account_key: &AcmeAccountKey,
        kid: Option<&str>,
        payload: Option<&serde_json::Value>,
        nonce: &mut String,
        domain: &str,
        authority: &str,
        options: &AcmeOrderOptions,
    ) -> Result<reqwest::Response, AcmeOrderError> {
        for attempt in 0..2 {
            let jws = account_key.sign_jws(url, nonce, kid, payload)?;
            let resp = self
                .http
                .post(url)
                .header(http::header::CONTENT_TYPE, "application/jose+json")
                .json(&jws)
                .send()
                .await
                .map_err(|e| TlsError::Acme(format!("ACME POST {url} failed: {e}")))?;
            if let Some(next_nonce) = extract_replay_nonce(&resp) {
                *nonce = next_nonce;
            }
            if resp.status().is_success() {
                return Ok(resp);
            }
            let status = resp.status();
            let retry_after = parse_retry_after(&resp);
            let body_text = resp.text().await.unwrap_or_default();
            if let Ok(problem) = serde_json::from_str::<AcmeProblemDetails>(&body_text) {
                // RFC 8555 Section 6.5: retry once on badNonce with the fresh Replay-Nonce.
                if attempt == 0
                    && problem
                        .problem_type
                        .to_ascii_lowercase()
                        .ends_with(":badnonce")
                {
                    if nonce.is_empty() {
                        *nonce = self.fetch_nonce(new_nonce_url).await?;
                    }
                    continue;
                }
                return Err(self.ca_problem_error(
                    &problem,
                    domain,
                    authority,
                    options,
                    retry_after,
                ));
            }
            return Err(AcmeOrderError::Tls(TlsError::Acme(format!(
                "ACME POST {url} returned HTTP {}: {}",
                status.as_u16(),
                body_text.trim()
            ))));
        }
        Err(AcmeOrderError::Tls(TlsError::Acme(format!(
            "ACME POST {url} failed after badNonce retry"
        ))))
    }

    #[allow(clippy::too_many_arguments)]
    async fn fulfill_authorization(
        &self,
        authz_url: &str,
        new_nonce_url: &str,
        account_key: &AcmeAccountKey,
        account_kid: &str,
        nonce: &mut String,
        domain: &str,
        authority: &str,
        storage: &dyn AcmeStorage,
        options: &AcmeOrderOptions,
    ) -> Result<(), AcmeOrderError> {
        let resp = self
            .signed_post(
                authz_url,
                new_nonce_url,
                account_key,
                Some(account_kid),
                None,
                nonce,
                domain,
                authority,
                options,
            )
            .await?;
        let authz: AcmeAuthorizationResponse = resp
            .json()
            .await
            .map_err(|e| TlsError::Acme(format!("invalid ACME authorization JSON: {e}")))?;
        if authz.status == "valid" {
            return Ok(());
        }

        // Choose DNS-01 if a DNS provider is configured and offered; otherwise HTTP-01.
        let use_dns01 = self.dns_provider.is_some()
            && authz
                .challenges
                .iter()
                .any(|c| c.challenge_type == "dns-01");

        let challenge = if use_dns01 {
            authz
                .challenges
                .iter()
                .find(|c| c.challenge_type == "dns-01")
        } else {
            authz
                .challenges
                .iter()
                .find(|c| c.challenge_type == "http-01")
        }
        .ok_or_else(|| {
            TlsError::Acme(format!(
                "ACME authorization for {domain} offered no supported challenge (http-01/dns-01)"
            ))
        })?;

        let key_authorization = format!("{}.{}", challenge.token, account_key.thumbprint);
        let dns_record_id: Option<String> = if use_dns01 {
            if let Some(ref provider) = self.dns_provider {
                let txt = acme_dns01_txt_value(&key_authorization);
                let rec_id = provider.create_txt_record(domain, &txt).await?;
                let _ = provider.verify_txt_record(domain, &txt).await;
                Some(rec_id)
            } else {
                None
            }
        } else {
            self.challenges
                .set(challenge.token.clone(), key_authorization.clone());
            storage
                .save_http01_challenge(domain, &challenge.token, &key_authorization)
                .await?;
            None
        };

        // Notify CA to validate challenge, then poll authorization until valid/invalid,
        // ALWAYS cleaning up challenge state in both memory/PG and DNS!
        let trigger_and_poll = async {
            let empty_obj = serde_json::json!({});
            let _ = self
                .signed_post(
                    &challenge.url,
                    new_nonce_url,
                    account_key,
                    Some(account_kid),
                    Some(&empty_obj),
                    nonce,
                    domain,
                    authority,
                    options,
                )
                .await?;

            for _ in 0..options.max_poll_attempts {
                let poll_resp = self
                    .signed_post(
                        authz_url,
                        new_nonce_url,
                        account_key,
                        Some(account_kid),
                        None,
                        nonce,
                        domain,
                        authority,
                        options,
                    )
                    .await?;
                let updated: AcmeAuthorizationResponse = poll_resp
                    .json()
                    .await
                    .map_err(|e| TlsError::Acme(format!("invalid ACME authz poll JSON: {e}")))?;
                match updated.status.as_str() {
                    "valid" => return Ok(()),
                    "invalid" => {
                        let problem = updated
                            .challenges
                            .into_iter()
                            .find_map(|c| c.error)
                            .unwrap_or_else(|| AcmeProblemDetails {
                                problem_type: "urn:ietf:params:acme:error:unauthorized".to_string(),
                                detail: format!("ACME challenge validation failed for {domain}."),
                                status: Some(403),
                                subproblems: Vec::new(),
                            });
                        return Err(
                            self.ca_problem_error(&problem, domain, authority, options, None)
                        );
                    }
                    _ => {
                        tokio::time::sleep(options.poll_interval).await;
                    }
                }
            }
            Err(AcmeOrderError::Tls(TlsError::Acme(format!(
                "timed out waiting for ACME authorization for {domain}"
            ))))
        }
        .await;

        // Guaranteed cleanup
        if use_dns01 {
            if let (Some(provider), Some(rec_id)) = (self.dns_provider.as_ref(), dns_record_id) {
                let _ = provider.delete_txt_record(domain, &rec_id).await;
            }
        } else {
            self.challenges.remove(&challenge.token);
            let _ = storage.delete_http01_challenge(&challenge.token).await;
        }

        trigger_and_poll
    }

    async fn handle_http_error(
        &self,
        resp: reqwest::Response,
        domain: &str,
        authority: &str,
        options: &AcmeOrderOptions,
    ) -> AcmeOrderError {
        let status = resp.status();
        let retry_after = parse_retry_after(&resp);
        let body = resp.text().await.unwrap_or_default();
        if let Ok(problem) = serde_json::from_str::<AcmeProblemDetails>(&body) {
            return self.ca_problem_error(&problem, domain, authority, options, retry_after);
        }
        AcmeOrderError::Tls(TlsError::Acme(format!(
            "ACME directory returned HTTP {}: {}",
            status.as_u16(),
            body.trim()
        )))
    }

    fn ca_problem_error(
        &self,
        problem: &AcmeProblemDetails,
        domain: &str,
        authority: &str,
        options: &AcmeOrderOptions,
        retry_after: Option<DateTime<Utc>>,
    ) -> AcmeOrderError {
        let classified = classify_acme_problem(
            problem,
            domain,
            authority,
            options.is_primary_host,
            retry_after,
        );
        AcmeOrderError::CaProblem {
            classified_reason: classified.reason.clone(),
            classified: Box::new(classified),
        }
    }
}

fn extract_replay_nonce(resp: &reqwest::Response) -> Option<String> {
    resp.headers()
        .get("replay-nonce")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn parse_retry_after(resp: &reqwest::Response) -> Option<DateTime<Utc>> {
    let raw = resp
        .headers()
        .get(http::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    if let Ok(secs) = raw.parse::<i64>() {
        return Some(Utc::now() + ChronoDuration::seconds(secs.max(0)));
    }
    DateTime::parse_from_rfc2822(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

#[cfg(test)]
mod account_key_tests {
    use super::*;
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::{
        EcdsaVerificationAlgorithm, Ed25519KeyPair, UnparsedPublicKey, VerificationAlgorithm,
        ECDSA_P256_SHA256_FIXED, ECDSA_P384_SHA384_FIXED, ECDSA_P521_SHA512_FIXED_SIGNING,
        RSA_PKCS1_2048_8192_SHA256,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The RSA key of RFC 7638's example (3.1), and the thumbprint it gives.
    const RFC_7638_N: &str = "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw";
    const RFC_7638_E: &str = "AQAB";
    const RFC_7638_THUMBPRINT: &str = "NzbLsXh8uDCcd-6MNwXF4W_7noWXFZAfHkxZsRGC9Xs";

    /// `bytes` as a positive DER INTEGER: a zero byte first when the high bit is set.
    fn der_unsigned(bytes: &[u8]) -> Vec<u8> {
        let mut content = Vec::with_capacity(bytes.len() + 1);
        if bytes.first().is_some_and(|byte| byte & 0x80 != 0) {
            content.push(0);
        }
        content.extend_from_slice(bytes);
        der_tlv(0x02, &content)
    }

    /// The PKCS#1 DER (`RSAPublicKey`) of the RSA public JWK `jwk`.
    fn rsa_public_key_of(jwk: &serde_json::Value) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let n = BASE64_URL.decode(jwk["n"].as_str().ok_or("jwk without n")?)?;
        let e = BASE64_URL.decode(jwk["e"].as_str().ok_or("jwk without e")?)?;
        Ok(der_sequence(&[der_unsigned(&n), der_unsigned(&e)]))
    }

    /// The inner private key of a PKCS#8 `PrivateKeyInfo`: an RSA key's `RSAPrivateKey`
    /// (PKCS#1), an elliptic-curve key's `ECPrivateKey` (SEC1).
    fn inner_key(pkcs8: &[u8]) -> Result<Vec<u8>, TlsError> {
        let (_, info, _) = read_der_tlv(pkcs8)?;
        let (_, _, rest) = read_der_tlv(info)?;
        let (_, _, rest) = read_der_tlv(rest)?;
        let (_, key, _) = read_der_tlv(rest)?;
        Ok(key.to_vec())
    }

    /// `jws` checked as an ACME server checks it: signed over `protected.payload` by
    /// `public_key` with `algorithm`. Its protected header.
    fn verified_header(
        jws: &serde_json::Value,
        algorithm: &'static dyn VerificationAlgorithm,
        public_key: &[u8],
    ) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        let protected = jws["protected"].as_str().ok_or("no protected header")?;
        let payload = jws["payload"].as_str().ok_or("no payload")?;
        let signature = BASE64_URL.decode(jws["signature"].as_str().ok_or("no signature")?)?;
        UnparsedPublicKey::new(algorithm, public_key)
            .verify(format!("{protected}.{payload}").as_bytes(), &signature)
            .map_err(|_| "the JWS signature does not verify")?;
        Ok(serde_json::from_slice(&BASE64_URL.decode(protected)?)?)
    }

    /// Signs a newAccount request and one of the account's own with `key`, and checks both.
    fn signs_requests_with(
        key: &AcmeAccountKey,
        algorithm: &'static dyn VerificationAlgorithm,
        public_key: &[u8],
    ) -> TestResult {
        let payload = serde_json::json!({ "termsOfServiceAgreed": true });
        let jws = key.sign_jws("https://ca.test/new-account", "n-1", None, Some(&payload))?;
        let header = verified_header(&jws, algorithm, public_key)?;
        assert_eq!(header["alg"], key.alg);
        assert_eq!(header["jwk"], key.jwk_value);
        assert_eq!(header["nonce"], "n-1");
        assert_eq!(header["url"], "https://ca.test/new-account");
        assert_eq!(
            BASE64_URL.decode(jws["payload"].as_str().ok_or("no payload")?)?,
            payload.to_string().into_bytes()
        );

        let jws = key.sign_jws(
            "https://ca.test/order/1",
            "n-2",
            Some("https://ca.test/acct/1"),
            None,
        )?;
        let header = verified_header(&jws, algorithm, public_key)?;
        assert_eq!(header["kid"], "https://ca.test/acct/1");
        assert!(header.get("jwk").is_none());
        assert_eq!(jws["payload"], "");

        // A request signed by another key is not this key's.
        let tampered = serde_json::json!({
            "protected": jws["protected"],
            "payload": BASE64_URL.encode(b"{}"),
            "signature": jws["signature"],
        });
        assert!(verified_header(&tampered, algorithm, public_key).is_err());
        assert_eq!(key.thumbprint, jwk_thumbprint(&key.canonical_jwk_json));
        Ok(())
    }

    #[test]
    fn an_rsa_jwk_and_its_thumbprint_are_rfc_7638s() -> TestResult {
        let n = BASE64_URL.decode(RFC_7638_N)?;
        let e = BASE64_URL.decode(RFC_7638_E)?;
        // DER writes the modulus after a zero byte: its high bit is set.
        assert!(n[0] & 0x80 != 0);
        let public_key = der_sequence(&[der_unsigned(&n), der_unsigned(&e)]);
        let jwk = rsa_canonical_jwk(&public_key)?;
        assert_eq!(
            jwk,
            format!(r#"{{"e":"{RFC_7638_E}","kty":"RSA","n":"{RFC_7638_N}"}}"#)
        );
        assert_eq!(jwk_thumbprint(&jwk), RFC_7638_THUMBPRINT);

        for not_rsa in [
            vec![0x02, 0x01, 0x01],
            der_sequence(&[der_unsigned(&e)]),
            Vec::new(),
        ] {
            assert!(rsa_canonical_jwk(&not_rsa).is_err());
        }
        Ok(())
    }

    #[test]
    fn rsa_account_keys_sign_rs256() -> TestResult {
        let generated = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let pkcs8: Pkcs8V1Der<'static> = generated.as_der()?;
        let pkcs8 = pkcs8.as_ref().to_vec();
        let public_key = generated.public_key().as_ref().to_vec();
        // PKCS#1, as acme-client's `createPrivateKey` wrote Node's, and PKCS#8, as openssl 3 does.
        for pem in [
            encode_pem("RSA PRIVATE KEY", &inner_key(&pkcs8)?),
            encode_pem("PRIVATE KEY", &pkcs8),
        ] {
            let key = AcmeAccountKey::from_pem(&pem)?;
            assert_eq!(key.alg, "RS256");
            assert_eq!(key.jwk_value["kty"], "RSA");
            // The JWK is the key's own public key, its modulus without DER's zero byte.
            assert_eq!(rsa_public_key_of(&key.jwk_value)?, public_key);
            let n = BASE64_URL.decode(key.jwk_value["n"].as_str().ok_or("no n")?)?;
            assert_eq!(n.len(), 256);
            assert_ne!(n[0], 0);
            assert_eq!(
                key.canonical_jwk_json,
                format!(
                    r#"{{"e":"{}","kty":"RSA","n":"{}"}}"#,
                    key.jwk_value["e"].as_str().unwrap_or(""),
                    key.jwk_value["n"].as_str().unwrap_or("")
                )
            );
            signs_requests_with(&key, &RSA_PKCS1_2048_8192_SHA256, &public_key)?;
        }
        Ok(())
    }

    #[test]
    fn elliptic_curve_account_keys_sign_es256_and_es384() -> TestResult {
        let rng = SystemRandom::new();
        let curves: [(
            &'static EcdsaSigningAlgorithm,
            &'static EcdsaVerificationAlgorithm,
            &str,
            &str,
            &[u8],
        ); 2] = [
            (
                &ECDSA_P256_SHA256_FIXED_SIGNING,
                &ECDSA_P256_SHA256_FIXED,
                "ES256",
                "P-256",
                &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07],
            ),
            (
                &ECDSA_P384_SHA384_FIXED_SIGNING,
                &ECDSA_P384_SHA384_FIXED,
                "ES384",
                "P-384",
                &[0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x22],
            ),
        ];
        for (signing, verifying, alg, crv, curve_oid) in curves {
            let pkcs8 = EcdsaKeyPair::generate_pkcs8(signing, &rng)?;
            let public_key = EcdsaKeyPair::from_pkcs8(signing, pkcs8.as_ref())?
                .public_key()
                .as_ref()
                .to_vec();
            // PKCS#8, and SEC1 after the `EC PARAMETERS` that `openssl ecparam -genkey` writes.
            let sec1 = format!(
                "{}{}",
                encode_pem("EC PARAMETERS", curve_oid),
                encode_pem("EC PRIVATE KEY", &inner_key(pkcs8.as_ref())?)
            );
            for pem in [encode_pem("PRIVATE KEY", pkcs8.as_ref()), sec1] {
                let key = AcmeAccountKey::from_pem(&pem)?;
                assert_eq!(key.alg, alg);
                assert_eq!(key.jwk_value["kty"], "EC");
                assert_eq!(key.jwk_value["crv"], crv);
                let x = BASE64_URL.decode(key.jwk_value["x"].as_str().ok_or("no x")?)?;
                let y = BASE64_URL.decode(key.jwk_value["y"].as_str().ok_or("no y")?)?;
                assert_eq!([&[0x04][..], &x, &y].concat(), public_key);
                assert_eq!(
                    key.canonical_jwk_json,
                    format!(
                        r#"{{"crv":"{crv}","kty":"EC","x":"{}","y":"{}"}}"#,
                        BASE64_URL.encode(&x),
                        BASE64_URL.encode(&y)
                    )
                );
                signs_requests_with(&key, verifying, &public_key)?;
            }
        }
        Ok(())
    }

    #[test]
    fn keys_let_s_encrypt_refuses_are_refused() -> TestResult {
        let rng = SystemRandom::new();
        let ed25519 = Ed25519KeyPair::generate_pkcs8(&rng)?;
        let p521 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P521_SHA512_FIXED_SIGNING, &rng)?;
        for not_an_account_key in [
            encode_pem("PRIVATE KEY", ed25519.as_ref()),
            encode_pem("PRIVATE KEY", p521.as_ref()),
            encode_pem("RSA PRIVATE KEY", &der_sequence(&[der_unsigned(&[1])])),
            encode_pem("EC PRIVATE KEY", &der_sequence(&[der_unsigned(&[1])])),
            encode_pem("CERTIFICATE", b"no key"),
            "-----BEGIN PRIVATE KEY-----\n!!!!\n-----END PRIVATE KEY-----\n".to_string(),
            "no key".to_string(),
            String::new(),
        ] {
            assert!(AcmeAccountKey::from_pem(&not_an_account_key).is_err());
        }
        Ok(())
    }

    #[test]
    fn account_keys_decode_as_node_decoded_them() {
        let pem = "-----BEGIN PRIVATE KEY-----\nMIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg\n-----END PRIVATE KEY-----\n";
        let documented = BASE64_STD.encode(pem);
        assert!(documented.starts_with("LS0tLS"));
        assert_eq!(decode_account_key(&documented).as_deref(), Some(pem));

        // Lines wrapped as `base64` wraps them, spaces around, the URL-safe alphabet, no padding,
        // and text after the padding: Node's `Buffer.from(value, "base64")` reads them all so.
        let wrapped = documented
            .as_bytes()
            .chunks(76)
            .map(String::from_utf8_lossy)
            .collect::<Vec<_>>()
            .join("\r\n");
        let url_safe = BASE64_URL.encode(pem);
        for value in [
            wrapped,
            format!("  {documented}\n"),
            url_safe.clone(),
            documented.trim_end_matches('=').to_string(),
            format!("{documented}=and after"),
        ] {
            assert_eq!(
                decode_account_key(&value).as_deref(),
                Some(pem),
                "{value:?}"
            );
        }
        assert_eq!(decode_base64_as_node("QUJD"), b"ABC");
        assert_eq!(decode_base64_as_node("QUI"), b"AB");
        assert_eq!(decode_base64_as_node("QUI="), b"AB");
        assert_eq!(decode_base64_as_node(" QU\tJ D\n"), b"ABC");
        assert_eq!(decode_base64_as_node("QUJD=QUJD"), b"ABC");
        assert_eq!(decode_base64_as_node("-_8"), [0xfb, 0xff]);
        // A last character alone holds no byte: Node reads none from it.
        assert_eq!(decode_base64_as_node("QUJDR"), b"ABC");

        // The PEM itself, and the `\n`s written in either made line breaks.
        let escaped = pem.trim_end().replace('\n', "\\n");
        assert_eq!(decode_account_key(pem).as_deref(), Some(pem.trim_end()));
        assert_eq!(
            decode_account_key(&escaped).as_deref(),
            Some(pem.trim_end())
        );
        assert_eq!(
            decode_account_key(&BASE64_STD.encode(&escaped)).as_deref(),
            Some(pem.trim_end())
        );

        for blank in ["", "  ", "\n\t "] {
            assert_eq!(decode_account_key(blank), None);
        }
    }
}
