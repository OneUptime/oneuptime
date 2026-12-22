//! The certificates nginx serves, as Node's services read them from
//! PostgreSQL: the certificates the owners of custom domains uploaded, the
//! Let's Encrypt certificates, and the primary host's. Read as OneUptime
//! itself (`isRoot`), without soft-deleted rows, in the order Node's reads
//! hand them back, and with each private key decrypted as `DatabaseService`
//! decrypts it (`EncryptedColumnValue.decrypt`).
//!
//! The app's route (`ingress_certificates`) reads them here, and so does the
//! ingress's database fallback (`oneuptime-ingress`).

use async_trait::async_trait;
use ou_crypto::{decrypt_with_rotation, ENCRYPTED_VALUE_PREFIX};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::text::js_trim;

/// The record that keeps the ACME account's own key
/// (`AcmeCertificate.ACME_ACCOUNT_KEY_RECORD_DOMAIN`): no domain's.
pub const ACME_ACCOUNT_KEY_RECORD_DOMAIN: &str = "__oneuptime_acme_account_key__";

/// Whether a Let's Encrypt record is one of OneUptime's own, never a
/// domain's (`AcmeCertificate.isInternalRecordDomain`).
pub fn is_internal_record_domain(domain: &str) -> bool {
    let normalized = js_trim(domain).to_lowercase();
    normalized == ACME_ACCOUNT_KEY_RECORD_DOMAIN || normalized.starts_with("__oneuptime_")
}

/// A kind of custom domain whose owner may upload a certificate, in the
/// order the ingress writes them: a name two kinds hold ends with the last
/// one's certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomDomainKind {
    /// A status page's domain (`StatusPageDomain`).
    StatusPage,
    /// A dashboard's domain (`DashboardDomain`).
    Dashboard,
    /// A form's domain (`FormDomain`).
    Form,
}

impl CustomDomainKind {
    /// Every kind, in the order the ingress writes them.
    pub const ALL: [Self; 3] = [Self::StatusPage, Self::Dashboard, Self::Form];

    /// The kind, as Node's log lines name it.
    pub fn words(self) -> &'static str {
        match self {
            Self::StatusPage => "status page",
            Self::Dashboard => "dashboard",
            Self::Form => "form",
        }
    }

    /// The kind's table.
    pub fn table(self) -> &'static str {
        match self {
            Self::StatusPage => "StatusPageDomain",
            Self::Dashboard => "DashboardDomain",
            Self::Form => "FormDomain",
        }
    }

    /// The column naming the status page, dashboard or form a domain of the
    /// kind opens.
    pub fn page_column(self) -> &'static str {
        match self {
            Self::StatusPage => "statusPageId",
            Self::Dashboard => "dashboardId",
            Self::Form => "formId",
        }
    }
}

/// A custom domain with an uploaded certificate, as `findAllBy` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedCertificateRow {
    /// `fullDomain`, as it is stored.
    pub full_domain: Option<String>,
    /// `customCertificate`.
    pub certificate: Option<String>,
    /// `customCertificateKey`, decrypted.
    pub key: Option<String>,
}

/// A Let's Encrypt certificate, as `AcmeCertificateService` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcmeCertificateRow {
    /// `_id`.
    pub id: Uuid,
    /// `domain`, as it is stored.
    pub domain: Option<String>,
    /// `certificate`.
    pub certificate: Option<String>,
    /// `certificateKey`, decrypted.
    pub key: Option<String>,
}

/// Why the certificates could not be read.
#[derive(Debug, thiserror::Error)]
pub enum CertificateReadError {
    /// PostgreSQL did not answer, or refused the read.
    #[error("{0}")]
    Database(#[from] sqlx::Error),
    /// A key that is OneUptime's ciphertext and cannot be decrypted, as
    /// `SaltedAES.decrypt` throws for it.
    #[error("Malformed UTF-8 data")]
    Undecryptable,
}

/// The certificates' rows, as the ingress's certificates are read.
#[async_trait]
pub trait CertificateRows: Send + Sync + std::fmt::Debug {
    /// Every custom domain of `kind` with an uploaded certificate: the switch
    /// on, and the certificate and its key there; newest first.
    async fn uploaded_certificates(
        &self,
        kind: CustomDomainKind,
    ) -> Result<Vec<UploadedCertificateRow>, CertificateReadError>;

    /// The names of those domains alone, as `AcmeWriteCertificates` reads
    /// them: no key is decrypted.
    async fn uploaded_certificate_domains(
        &self,
        kind: CustomDomainKind,
    ) -> Result<Vec<Option<String>>, CertificateReadError>;

    /// At most `limit` Let's Encrypt certificates past `after`, in the order
    /// of their ids (`forEachBatchByKeyset`).
    async fn acme_certificates_after(
        &self,
        after: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<AcmeCertificateRow>, CertificateReadError>;

    /// The Let's Encrypt certificate of `domain`, as it is stored, newest
    /// first (`findOneBy`).
    async fn acme_certificate_of(
        &self,
        domain: &str,
    ) -> Result<Option<AcmeCertificateRow>, CertificateReadError>;
}

/// The Let's Encrypt certificates a batch at a time, as
/// `forEachBatchByKeyset` reads them: past the last id of the batch before,
/// until a batch comes back short.
#[derive(Debug)]
pub struct AcmeCertificateBatches<'a> {
    rows: &'a dyn CertificateRows,
    batch_size: i64,
    after: Option<Uuid>,
    done: bool,
}

impl<'a> AcmeCertificateBatches<'a> {
    /// Batches of `batch_size` certificates.
    pub fn new(rows: &'a dyn CertificateRows, batch_size: i64) -> Self {
        Self {
            rows,
            batch_size: batch_size.max(1),
            after: None,
            done: false,
        }
    }

    /// The next batch, or `None` after the last.
    pub async fn next_batch(
        &mut self,
    ) -> Result<Option<Vec<AcmeCertificateRow>>, CertificateReadError> {
        if self.done {
            return Ok(None);
        }
        let batch = self
            .rows
            .acme_certificates_after(self.after, self.batch_size)
            .await?;
        self.done = i64::try_from(batch.len()).unwrap_or(i64::MAX) < self.batch_size;
        self.after = batch.last().map(|row| row.id);
        Ok(Some(batch).filter(|batch| !batch.is_empty()))
    }
}

/// `ENCRYPTION_SECRET`, and `ENCRYPTION_SECRET_PREVIOUS` while a rotation is
/// under way: the keys the private keys are kept under.
#[derive(Clone)]
pub struct EncryptionSecrets {
    current: String,
    previous: Option<String>,
}

impl std::fmt::Debug for EncryptionSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncryptionSecrets")
            .field("has_previous", &self.previous.is_some())
            .finish()
    }
}

impl EncryptionSecrets {
    /// The keys, as `PgServiceConfig` holds them.
    pub fn new(current: impl Into<String>, previous: Option<String>) -> Self {
        Self {
            current: current.into(),
            previous,
        }
    }

    /// `ENCRYPTION_SECRET`: the key this server encrypts with.
    pub fn current(&self) -> &str {
        &self.current
    }

    /// `ENCRYPTION_SECRET_PREVIOUS`, while a rotation is under way.
    pub fn previous(&self) -> Option<&str> {
        self.previous.as_deref()
    }

    /// A private key as it is stored: encrypted with `ENCRYPTION_SECRET`, as
    /// `DatabaseService.encrypt` stores an encrypted column
    /// (`EncryptedColumnValue.encrypt`). Empty stays empty.
    pub fn encrypt(&self, plaintext: &str) -> String {
        ou_crypto::encrypt(plaintext, &self.current)
    }

    /// A stored key, as a read hands it on: a ciphertext decrypted, in a
    /// HashedString's envelope or not, and anything else as it is - a key
    /// stored before its column was kept encrypted reads as itself
    /// (`EncryptedColumnValue.decrypt`).
    pub fn decrypt(&self, stored: Option<String>) -> Result<Option<String>, CertificateReadError> {
        let Some(stored) = stored.filter(|stored| !stored.is_empty()) else {
            return Ok(None);
        };
        let unwrapped = unwrap_hashed_string_envelope(stored);
        if !unwrapped.starts_with(ENCRYPTED_VALUE_PREFIX) {
            return Ok(Some(unwrapped));
        }
        decrypt_with_rotation(&unwrapped, &self.current, self.previous.as_deref())
            .map(Some)
            .map_err(|_| CertificateReadError::Undecryptable)
    }
}

/// The ciphertext a HashedString's envelope holds
/// (`{"_type":"HashedString","value":...}`), or the value as it is.
fn unwrap_hashed_string_envelope(stored: String) -> String {
    if !stored.starts_with('{') {
        return stored;
    }
    match serde_json::from_str::<Value>(&stored) {
        Ok(Value::Object(object))
            if object.get("_type").and_then(Value::as_str) == Some("HashedString") =>
        {
            match object.get("value") {
                Some(Value::String(value)) => value.clone(),
                _ => stored,
            }
        }
        _ => stored,
    }
}

/// The certificates' rows in PostgreSQL.
#[derive(Clone)]
pub struct PgCertificateRows {
    pool: PgPool,
    secrets: EncryptionSecrets,
}

impl std::fmt::Debug for PgCertificateRows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgCertificateRows")
            .field("secrets", &self.secrets)
            .finish_non_exhaustive()
    }
}

impl PgCertificateRows {
    /// The rows of the database `pool` connects to, the keys decrypted with
    /// `secrets`.
    pub fn new(pool: PgPool, secrets: EncryptionSecrets) -> Self {
        Self { pool, secrets }
    }
}

/// The custom domains of a kind with an uploaded certificate, as
/// `WriteCustomCertsToDisk` asks for them.
fn uploaded_sql(kind: CustomDomainKind, columns: &str) -> String {
    format!(
        "SELECT {columns} FROM \"{}\" WHERE \"isCustomCertificate\" = true \
         AND \"customCertificate\" IS NOT NULL AND \"customCertificateKey\" IS NOT NULL \
         AND \"deletedAt\" IS NULL ORDER BY \"createdAt\" DESC, \"_id\" ASC",
        kind.table()
    )
}

const ACME_AFTER_SQL: &str = "SELECT \"_id\", \"domain\", \"certificate\", \"certificateKey\" \
     FROM \"AcmeCertificate\" WHERE \"deletedAt\" IS NULL \
     AND ($1::uuid IS NULL OR \"_id\" > $1) ORDER BY \"_id\" ASC LIMIT $2";

const ACME_OF_DOMAIN_SQL: &str = "SELECT \"_id\", \"domain\", \"certificate\", \"certificateKey\" \
     FROM \"AcmeCertificate\" WHERE \"domain\" = $1 AND \"deletedAt\" IS NULL \
     ORDER BY \"createdAt\" DESC, \"_id\" ASC LIMIT 1";

type AcmeTuple = (Uuid, Option<String>, Option<String>, Option<String>);

impl PgCertificateRows {
    fn acme_row(&self, row: AcmeTuple) -> Result<AcmeCertificateRow, CertificateReadError> {
        let (id, domain, certificate, key) = row;
        Ok(AcmeCertificateRow {
            id,
            domain,
            certificate,
            key: self.secrets.decrypt(key)?,
        })
    }
}

#[async_trait]
impl CertificateRows for PgCertificateRows {
    async fn uploaded_certificates(
        &self,
        kind: CustomDomainKind,
    ) -> Result<Vec<UploadedCertificateRow>, CertificateReadError> {
        let sql = uploaded_sql(
            kind,
            "\"fullDomain\", \"customCertificate\", \"customCertificateKey\"",
        );
        let rows: Vec<(Option<String>, Option<String>, Option<String>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter()
            .map(|(full_domain, certificate, key)| {
                Ok(UploadedCertificateRow {
                    full_domain,
                    certificate,
                    key: self.secrets.decrypt(key)?,
                })
            })
            .collect()
    }

    async fn uploaded_certificate_domains(
        &self,
        kind: CustomDomainKind,
    ) -> Result<Vec<Option<String>>, CertificateReadError> {
        let sql = uploaded_sql(kind, "\"fullDomain\"");
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(&self.pool)
            .await?)
    }

    async fn acme_certificates_after(
        &self,
        after: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<AcmeCertificateRow>, CertificateReadError> {
        let rows: Vec<AcmeTuple> = sqlx::query_as(ACME_AFTER_SQL)
            .bind(after)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(|row| self.acme_row(row)).collect()
    }

    async fn acme_certificate_of(
        &self,
        domain: &str,
    ) -> Result<Option<AcmeCertificateRow>, CertificateReadError> {
        let row: Option<AcmeTuple> = sqlx::query_as(ACME_OF_DOMAIN_SQL)
            .bind(domain)
            .fetch_optional(&self.pool)
            .await?;
        row.map(|row| self.acme_row(row)).transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_records_are_no_domains() {
        assert!(is_internal_record_domain(
            " __OneUptime_ACME_account_key__ "
        ));
        assert!(is_internal_record_domain("__oneuptime_other"));
        assert!(!is_internal_record_domain("status.acme.com"));
        assert_eq!(
            CustomDomainKind::ALL.map(CustomDomainKind::words),
            ["status page", "dashboard", "form"]
        );
    }

    #[test]
    fn keys_read_as_node_reads_them() -> Result<(), CertificateReadError> {
        let secrets = EncryptionSecrets::new("current", Some("previous".to_string()));
        let sealed = ou_crypto::encrypt("-----BEGIN PRIVATE KEY-----", "previous");
        assert_eq!(
            secrets.decrypt(Some(sealed.clone()))?.as_deref(),
            Some("-----BEGIN PRIVATE KEY-----")
        );
        let envelope = serde_json::json!({ "_type": "HashedString", "value": sealed }).to_string();
        assert_eq!(
            secrets.decrypt(Some(envelope))?.as_deref(),
            Some("-----BEGIN PRIVATE KEY-----")
        );
        // Not our ciphertext: as it is, the envelope's value included.
        assert_eq!(
            secrets.decrypt(Some("plain".into()))?.as_deref(),
            Some("plain")
        );
        let plain_envelope = r#"{"_type":"HashedString","value":"plain"}"#.to_string();
        assert_eq!(
            secrets.decrypt(Some(plain_envelope))?.as_deref(),
            Some("plain")
        );
        for other in [
            r#"{"_type":"HashedString","value":1}"#,
            r#"{"_type":"Other"}"#,
            "{not json",
        ] {
            assert_eq!(secrets.decrypt(Some(other.into()))?.as_deref(), Some(other));
        }
        assert_eq!(secrets.decrypt(Some(String::new()))?, None);
        assert_eq!(secrets.decrypt(None)?, None);
        assert!(matches!(
            secrets.decrypt(Some(format!("{ENCRYPTED_VALUE_PREFIX}\u{1}"))),
            Err(CertificateReadError::Undecryptable)
        ));
        assert!(format!("{secrets:?}").contains("has_previous: true"));
        Ok(())
    }

    #[test]
    fn keys_are_stored_as_node_stored_them() -> Result<(), CertificateReadError> {
        let secrets = EncryptionSecrets::new("current", None);
        let stored = secrets.encrypt("-----BEGIN PRIVATE KEY-----");
        assert!(stored.starts_with(ENCRYPTED_VALUE_PREFIX));
        // Salted at random, as `SaltedAES` encrypts.
        assert_ne!(stored, secrets.encrypt("-----BEGIN PRIVATE KEY-----"));
        assert_eq!(
            ou_crypto::decrypt_with_rotation(&stored, "current", None).ok(),
            Some("-----BEGIN PRIVATE KEY-----".to_string())
        );
        assert_eq!(
            secrets.decrypt(Some(stored))?.as_deref(),
            Some("-----BEGIN PRIVATE KEY-----")
        );
        assert_eq!(secrets.encrypt(""), "");
        Ok(())
    }
}
