//! Uploaded custom-domain certificate validation and persistent ACME storage backends
//! (`PgAcmeStorage` + `InMemoryAcmeStorage`).

use crate::tls::{
    certificate_covers_host, encode_pem, normalize_hostname, parse_pem_blocks, parse_x509_der,
    ParsedX509Info, TlsError,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_admin::certificates::{EncryptionSecrets, ACME_ACCOUNT_KEY_RECORD_DOMAIN};
#[cfg(any(test, feature = "testing"))]
use parking_lot::RwLock;
use rustls::sign::CertifiedKey;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, PrivateSec1KeyDer};
use sqlx::PgPool;
#[cfg(any(test, feature = "testing"))]
use std::collections::HashMap;
use std::fmt;
use uuid::Uuid;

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
/// timestamp `now` (`UploadedCertificate.assertServable`): the certificate first, then its key.
/// Never logs or quotes private key material.
pub fn validate_uploaded_custom_domain_certificate(
    domain: &str,
    cert_pem: Option<&str>,
    key_pem: Option<&str>,
    now: DateTime<Utc>,
) -> Result<ValidatedUploadedCertificate, UploadedCertificateError> {
    let refused = |message| Err(UploadedCertificateError { message });
    let cert_trimmed = cert_pem.map(str::trim).unwrap_or("");
    let key_trimmed = key_pem.map(str::trim).unwrap_or("");
    if cert_trimmed.is_empty() || key_trimmed.is_empty() {
        return refused(UPLOADED_CERTIFICATE_MISSING_MESSAGE);
    }

    // 1. Read the chain, whose first certificate is the domain's own.
    let Some((leaf, chain)) = read_uploaded_chain(cert_trimmed) else {
        return refused(UPLOADED_CERTIFICATE_UNREADABLE_MESSAGE);
    };

    // 2. Verify validity window at `now`.
    if leaf.not_after <= now {
        return refused(UPLOADED_CERTIFICATE_EXPIRED_MESSAGE);
    }
    if leaf.not_before > now {
        return refused(UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE);
    }

    // 3. Verify leaf SANs / CN cover `domain` (wildcards supported).
    let hostname = normalize_hostname(domain);
    let hostname = hostname.trim_end_matches('.');
    if !hostname.is_empty() && !certificate_covers_host(&leaf, hostname) {
        return refused(UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE);
    }

    // 4. Validate private key PEM (reject passphrase-encrypted keys explicitly).
    if key_trimmed.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----")
        || key_trimmed.contains("Proc-Type: 4,ENCRYPTED")
    {
        return refused(UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE);
    }
    let (key_label, key_der_bytes, key_der) = parse_uploaded_key_der(key_trimmed)?;
    let Ok(signing_key) = rustls::crypto::aws_lc_rs::sign::any_supported_type(&key_der) else {
        return refused(UPLOADED_KEY_UNREADABLE_MESSAGE);
    };

    // 5. Re-encode validated DER blocks as canonical 64-char RFC 7468 PEM so indented, one-line,
    // tabbed, or blank-line pastes are stored in the exact form nginx/OpenSSL reads (#21737).
    let canonical_cert_pem: String = chain
        .iter()
        .map(|cert| encode_pem("CERTIFICATE", cert.as_ref()))
        .collect();
    let canonical_key_pem = encode_pem(&key_label, &key_der_bytes);

    // 6. Verify private key matches the leaf (first) certificate in the chain.
    if CertifiedKey::new(chain, signing_key).keys_match().is_err() {
        return refused(UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE);
    }

    Ok(ValidatedUploadedCertificate {
        certificate_pem: canonical_cert_pem,
        private_key_pem: canonical_key_pem,
        issued_at: leaf.not_before,
        expires_at: leaf.not_after,
    })
}

/// Re-encodes valid PEM blocks in `pem_text` as canonical 64-character-per-line RFC 7468 PEM
/// so pasted certificates or keys with indentation, single-line spacing, tabs, or blank lines
/// are stored in the form nginx/OpenSSL reads (#21737). Returns `None` if `pem_text` has no
/// valid PEM blocks, any block fails base64 decoding, or it carries legacy PEM encryption headers.
pub fn canonicalize_uploaded_pem(pem_text: &str) -> Option<String> {
    if pem_text.contains("Proc-Type:") || pem_text.contains("DEK-Info:") {
        return None;
    }
    let blocks = parse_pem_blocks(pem_text);
    if blocks.is_empty() {
        return None;
    }
    let mut out = String::new();
    for (label, decoded) in blocks {
        if label.is_empty() {
            return None;
        }
        let der = decoded.ok()?;
        if der.is_empty() {
            return None;
        }
        out.push_str(&encode_pem(&label, &der));
    }
    Some(out)
}

/// When an uploaded certificate ends (`UploadedCertificate.expiryOf`): the first of its chain, the
/// domain's own; `None` for one that cannot be read.
pub fn uploaded_certificate_expiry(cert_pem: &str) -> Option<DateTime<Utc>> {
    read_uploaded_chain(cert_pem).map(|(leaf, _)| leaf.not_after)
}

/// The certificates of an uploaded chain with what the first of them says; `None` where that one
/// cannot be read, or the PEM of another.
fn read_uploaded_chain(cert_pem: &str) -> Option<(ParsedX509Info, Vec<CertificateDer<'static>>)> {
    let mut leaf = None;
    let mut chain = Vec::new();
    for (label, decoded) in parse_pem_blocks(cert_pem) {
        if label != "CERTIFICATE" {
            continue;
        }
        let der = decoded.ok()?;
        if leaf.is_none() {
            leaf = Some(parse_x509_der(&der).ok()?);
        }
        chain.push(CertificateDer::from(der));
    }
    Some((leaf?, chain))
}

fn parse_uploaded_key_der(
    key_pem: &str,
) -> Result<(String, Vec<u8>, PrivateKeyDer<'static>), UploadedCertificateError> {
    for (label, decoded) in parse_pem_blocks(key_pem) {
        if !label.ends_with("PRIVATE KEY") {
            continue;
        }
        let der = decoded.map_err(|_| UploadedCertificateError {
            message: UPLOADED_KEY_UNREADABLE_MESSAGE,
        })?;
        let key_der = match label.as_str() {
            "PRIVATE KEY" => PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(der.clone())),
            "EC PRIVATE KEY" => PrivateKeyDer::Sec1(PrivateSec1KeyDer::from(der.clone())),
            "RSA PRIVATE KEY" => PrivateKeyDer::Pkcs1(der.clone().into()),
            _ => {
                return Err(UploadedCertificateError {
                    message: UPLOADED_KEY_UNREADABLE_MESSAGE,
                });
            }
        };
        return Ok((label, der, key_der));
    }
    Err(UploadedCertificateError {
        message: UPLOADED_KEY_UNREADABLE_MESSAGE,
    })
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
     "version", "createdAt", "updatedAt", "createdByActorType")
    VALUES ($1, $2, $3, $4, $5, TIMESTAMPTZ '9999-12-31 23:59:59+00', 1, $5, $5, 'System')"#;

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
               ("_id", "domain", "token", "challenge", "version", "createdAt", "updatedAt",
                   "createdByActorType")
               VALUES ($1, $2, $3, $4, 1, $5, $5, 'System')"#,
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
                    "version", "createdAt", "updatedAt", "createdByActorType")
                   VALUES ($1, $2, $3, $4, $5, $6, 1, $7, $7, 'System')"#,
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
}

/// In-memory [`AcmeStorage`] for unit and integration tests.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Default)]
pub struct InMemoryAcmeStorage {
    account_key: RwLock<Option<String>>,
    challenges: RwLock<HashMap<String, String>>,
    certificates: RwLock<HashMap<String, StoredAcmeCertificate>>,
}

#[cfg(any(test, feature = "testing"))]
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

#[cfg(any(test, feature = "testing"))]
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
}

#[cfg(test)]
mod storage_coverage_tests {
    use super::*;

    #[tokio::test]
    async fn in_memory_storage_challenge_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let storage = InMemoryAcmeStorage::default();
        assert_eq!(storage.get_challenge("tok-1"), None);
        storage
            .save_http01_challenge("status.example.test", "tok-1", "key-auth-1")
            .await?;
        assert_eq!(
            storage.get_challenge("tok-1").as_deref(),
            Some("key-auth-1")
        );
        storage.delete_http01_challenge("tok-1").await?;
        assert_eq!(storage.get_challenge("tok-1"), None);
        Ok(())
    }
}
