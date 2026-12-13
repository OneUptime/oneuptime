//! `POST /api/ingress/certificates`: the certificates the ingress serves,
//! as `packages/App/API/IngressCertificates.ts` answers them (#12140).
//!
//! The ingress asks for one set at a time - the primary host's Let's
//! Encrypt certificate, or every custom domain's - with the ETag of the
//! copy it has, behind the cluster key. The answer is NDJSON: a line per
//! certificate (`domain`, `certificate`, `key`), then a last line with the
//! set's ETag (the SHA-256 of `JSON.stringify([domain, certificate, key])`
//! and a newline, per certificate) and how many there were; or, when the
//! ingress's copy is current, only that last line, `unchanged`. The ingress
//! is not ready until its first copy, so a server without this route keeps
//! the whole stack waiting.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use ou_crypto::{decrypt_with_rotation, ENCRYPTED_VALUE_PREFIX};
use ou_security::ClusterKeyAuthorization;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::types::Uuid;
use sqlx::PgPool;

/// Where Node mounts it.
pub const PATH: &str = "/api/ingress/certificates";

/// How many Let's Encrypt certificates are read at a time (Node's `ACME_CERTIFICATES_PER_BATCH`).
pub const ACME_CERTIFICATES_PER_BATCH: i64 = 500;

/// The row the ACME account's key is kept in, which is no domain's certificate
/// (`AcmeCertificate.ACME_ACCOUNT_KEY_RECORD_DOMAIN`).
pub const ACME_ACCOUNT_KEY_RECORD_DOMAIN: &str = "__oneuptime_acme_account_key__";

/// The answer's content type.
pub const NDJSON_CONTENT_TYPE: &str = "application/x-ndjson; charset=utf-8";

/// A set of certificates the ingress asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateSet {
    /// The primary host's Let's Encrypt certificate.
    PrimaryHost,
    /// Every custom domain's certificate: those uploaded, then Let's Encrypt's.
    CustomDomains,
}

impl CertificateSet {
    /// The sets, in Node's `INGRESS_CERTIFICATE_SETS` order.
    pub const ALL: [Self; 2] = [Self::PrimaryHost, Self::CustomDomains];

    /// Its name in the request.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PrimaryHost => "primary-host",
            Self::CustomDomains => "custom-domains",
        }
    }

    /// The set a request's body names (Node's `readSet`).
    pub fn read(body: &Value) -> Result<Self, String> {
        let named = body.get("set").and_then(Value::as_str);
        Self::ALL
            .into_iter()
            .find(|set| Some(set.as_str()) == named)
            .ok_or_else(|| {
                format!(
                    "Name the set of certificates: {}.",
                    Self::ALL.map(Self::as_str).join(" or ")
                )
            })
    }
}

/// The ETag a request's body carries, or `""` (Node's `readEtag`).
pub fn read_etag(body: &Value) -> String {
    body.get("etag")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// One certificate, as a line of the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IngressCertificate {
    /// The domain it is for, trimmed and lower-cased.
    pub domain: String,
    /// The certificate chain, in PEM.
    pub certificate: String,
    /// Its private key, in PEM.
    pub key: String,
}

impl IngressCertificate {
    /// What it adds to its set's ETag: `JSON.stringify([domain, certificate, key])`
    /// and a newline.
    fn add_to_etag(&self, hash: &mut Sha256) {
        let entry = json!([self.domain, self.certificate, self.key]);
        hash.update(format!("{entry}\n").as_bytes());
    }

    fn line(&self) -> String {
        // In the fields' order, as Node's JSON.stringify writes them; text
        // and numbers always serialize.
        format!("{}\n", serde_json::to_string(self).unwrap_or_default())
    }
}

/// The last line of an answer.
#[derive(Debug, Serialize)]
struct LastLine<'a> {
    end: bool,
    etag: &'a str,
    unchanged: bool,
    count: u64,
}

impl LastLine<'_> {
    fn line(&self) -> String {
        // In the fields' order, as Node's JSON.stringify writes them; text
        // and numbers always serialize.
        format!("{}\n", serde_json::to_string(self).unwrap_or_default())
    }
}

/// Node's `domainOf`: trimmed and lower-cased.
fn domain_of(value: &str) -> String {
    value.trim().to_lowercase()
}

/// Whether `domain` is one of the rows Node keeps that are no domain's
/// (`AcmeCertificate.isInternalRecordDomain`).
pub fn is_internal_record_domain(domain: &str) -> bool {
    let normalized = domain.trim().to_lowercase();
    normalized == ACME_ACCOUNT_KEY_RECORD_DOMAIN || normalized.starts_with("__oneuptime_")
}

/// Node's `Domain.isValidDomain`: labels of letters, digits and inner
/// hyphens, at most 63 long, and a top-level label of 2 to 63 letters; 253
/// characters in all at most.
pub fn is_valid_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 {
        return false;
    }
    let Some((labels, top)) = domain.rsplit_once('.') else {
        return false;
    };
    let top_ok = (2..=63).contains(&top.len()) && top.bytes().all(|b| b.is_ascii_alphabetic());
    let label_ok = |label: &str| {
        let bytes = label.as_bytes();
        (1..=63).contains(&bytes.len())
            && bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
            && bytes.first() != Some(&b'-')
            && bytes.last() != Some(&b'-')
    };
    top_ok && labels.split('.').all(label_ok)
}

/// Node's `HostAddressUtil.stripPort`: the host of `host:port`, a bracketed
/// IPv6 address as it is, and anything with more than one colon as it is.
pub fn strip_port(host_and_port: &str) -> &str {
    let value = host_and_port.trim();
    if let (true, Some(closing)) = (value.starts_with('['), value.find(']')) {
        return &value[..=closing];
    }
    match (value.find(':'), value.rfind(':')) {
        (Some(first), Some(last)) if first == last => &value[..first],
        _ => value,
    }
}

/// The certificates' rows, read from Node's tables with the stored keys
/// decrypted as Node's `EncryptedColumnValue.decrypt` reads them.
#[derive(Debug, Clone)]
pub struct CertificateReader {
    postgres: PgPool,
    host: String,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
}

/// The tables an uploaded certificate is kept in, in Node's order.
const UPLOADED_CERTIFICATE_TABLES: [(&str, &str); 3] = [
    ("status page", "StatusPageDomain"),
    ("dashboard", "DashboardDomain"),
    ("form", "FormDomain"),
];

/// A Let's Encrypt row: its id, domain, certificate and stored key.
type AcmeRow = (Uuid, String, String, String);

impl CertificateReader {
    /// Reads from `postgres` for the primary host `host`, decrypting with
    /// `ENCRYPTION_SECRET` (and `ENCRYPTION_SECRET_PREVIOUS` while it rotates).
    pub fn new(
        postgres: PgPool,
        host: impl Into<String>,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        Self {
            postgres,
            host: host.into(),
            encryption_secret: encryption_secret.into(),
            previous_encryption_secret,
        }
    }

    /// A stored key as Node reads it: ciphertext decrypted, anything else as
    /// it is, and `""` for ciphertext no secret opens.
    fn decrypt(&self, stored: &str) -> String {
        if !stored.starts_with(ENCRYPTED_VALUE_PREFIX) {
            return stored.to_string();
        }
        decrypt_with_rotation(
            stored,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
        .unwrap_or_default()
    }

    /// The primary host's Let's Encrypt certificate, if it has one.
    pub async fn primary_host(&self) -> Result<Option<IngressCertificate>, sqlx::Error> {
        let lowered = self.host.trim().to_lowercase();
        let hostname = strip_port(&lowered);
        if !is_valid_domain(hostname) || is_internal_record_domain(hostname) {
            return Ok(None);
        }
        let row: Option<(String, String)> = sqlx::query_as(
            r#"SELECT "certificate", "certificateKey" FROM "AcmeCertificate"
               WHERE "domain" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(hostname)
        .fetch_optional(&self.postgres)
        .await?;
        Ok(row.and_then(|(certificate, stored_key)| {
            let key = self.decrypt(&stored_key);
            (!certificate.is_empty() && !key.is_empty()).then(|| IngressCertificate {
                domain: hostname.to_string(),
                certificate,
                key,
            })
        }))
    }

    /// The certificates customers uploaded for their status pages',
    /// dashboards' and forms' domains, each domain once (a later table's
    /// row in the place of the first's), and every domain that has one,
    /// whose Let's Encrypt certificate is not sent.
    pub async fn uploaded(
        &self,
    ) -> Result<(Vec<IngressCertificate>, HashSet<String>), sqlx::Error> {
        let mut with_uploads = HashSet::new();
        let mut uploaded: Vec<IngressCertificate> = Vec::new();
        let mut positions: HashMap<String, usize> = HashMap::new();
        for (kind, table) in UPLOADED_CERTIFICATE_TABLES {
            let statement = format!(
                r#"SELECT "fullDomain", "customCertificate", "customCertificateKey" FROM "{table}"
                   WHERE "isCustomCertificate" = true AND "customCertificate" IS NOT NULL
                     AND "customCertificateKey" IS NOT NULL AND "deletedAt" IS NULL"#
            );
            let rows: Vec<(String, String, String)> =
                sqlx::query_as(&statement).fetch_all(&self.postgres).await?;
            let mut rows: Vec<(String, String, String)> = rows
                .into_iter()
                .map(|(domain, certificate, key)| (domain_of(&domain), certificate, key))
                .filter(|(domain, _, _)| !domain.is_empty())
                .collect();
            rows.sort_by(|a, b| a.0.cmp(&b.0));
            for (domain, certificate, stored_key) in rows {
                with_uploads.insert(domain.clone());
                let key = self.decrypt(&stored_key);
                if certificate.is_empty() || key.is_empty() {
                    let message = format!(
                        "Not sending the uploaded certificate of the {kind} domain {domain} to the ingress: its certificate or key is missing."
                    );
                    tracing::error!(%domain, "{message}");
                    continue;
                }
                let line = IngressCertificate {
                    domain: domain.clone(),
                    certificate,
                    key,
                };
                match positions.get(&domain) {
                    Some(&at) => uploaded[at] = line,
                    None => {
                        positions.insert(domain, uploaded.len());
                        uploaded.push(line);
                    }
                }
            }
        }
        Ok((uploaded, with_uploads))
    }

    /// The Let's Encrypt rows after `after`, in id order, a batch at a time.
    async fn acme_batch(&self, after: Option<Uuid>) -> Result<Vec<AcmeRow>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "_id", "domain", "certificate", "certificateKey" FROM "AcmeCertificate"
               WHERE "deletedAt" IS NULL AND ($1::uuid IS NULL OR "_id" > $1)
               ORDER BY "_id" ASC LIMIT $2"#,
        )
        .bind(after)
        .bind(ACME_CERTIFICATES_PER_BATCH)
        .fetch_all(&self.postgres)
        .await
    }

    /// The certificates of `rows` the ingress is sent: none for a row that
    /// is no domain's, nor for a domain with an uploaded certificate.
    fn acme_certificates(
        &self,
        rows: Vec<AcmeRow>,
        with_uploads: &HashSet<String>,
    ) -> Vec<IngressCertificate> {
        let mut certificates = Vec::new();
        for (_, domain, certificate, stored_key) in rows {
            let domain = domain_of(&domain);
            if domain.is_empty()
                || is_internal_record_domain(&domain)
                || with_uploads.contains(&domain)
            {
                continue;
            }
            let key = self.decrypt(&stored_key);
            if certificate.is_empty() || key.is_empty() {
                let message = format!(
                    "Not sending the Let's Encrypt certificate of {domain} to the ingress: its certificate or private key could not be read. Check that ENCRYPTION_SECRET is the one it was stored with."
                );
                tracing::error!(%domain, "{message}");
                continue;
            }
            certificates.push(IngressCertificate {
                domain,
                certificate,
                key,
            });
        }
        certificates
    }

    /// The first certificates of `set`, and where its Let's Encrypt rows go on.
    async fn start(&self, set: CertificateSet) -> Result<Lines, sqlx::Error> {
        match set {
            CertificateSet::PrimaryHost => Ok(Lines {
                ready: self.primary_host().await?.into_iter().collect(),
                after: None,
                with_uploads: HashSet::new(),
            }),
            CertificateSet::CustomDomains => {
                let (uploaded, with_uploads) = self.uploaded().await?;
                Ok(Lines {
                    ready: uploaded.into(),
                    after: Some(None),
                    with_uploads,
                })
            }
        }
    }

    /// Every certificate of `set`, in the answer's order.
    pub async fn all(&self, set: CertificateSet) -> Result<Vec<IngressCertificate>, sqlx::Error> {
        let mut lines = self.start(set).await?;
        let mut all = Vec::new();
        while let Some(certificate) = lines.next(self).await? {
            all.push(certificate);
        }
        Ok(all)
    }

    /// The ETag of `set` as it is now (Node's `etagOf`).
    pub async fn etag_of(&self, set: CertificateSet) -> Result<String, sqlx::Error> {
        let mut hash = Sha256::new();
        for certificate in self.all(set).await? {
            certificate.add_to_etag(&mut hash);
        }
        Ok(hex::encode(hash.finalize()))
    }
}

/// An answer's certificates still to send: those read, then the Let's
/// Encrypt rows after `after` (`None` once they are all read).
#[derive(Debug)]
struct Lines {
    ready: VecDeque<IngressCertificate>,
    after: Option<Option<Uuid>>,
    with_uploads: HashSet<String>,
}

impl Lines {
    async fn next(
        &mut self,
        reader: &CertificateReader,
    ) -> Result<Option<IngressCertificate>, sqlx::Error> {
        loop {
            if let Some(certificate) = self.ready.pop_front() {
                return Ok(Some(certificate));
            }
            let Some(after) = self.after else {
                return Ok(None);
            };
            let rows = reader.acme_batch(after).await?;
            let full = i64::try_from(rows.len()).unwrap_or(i64::MAX) >= ACME_CERTIFICATES_PER_BATCH;
            self.after = rows.last().map(|row| Some(row.0)).filter(|_| full);
            self.ready = reader.acme_certificates(rows, &self.with_uploads).into();
        }
    }
}

/// The routes, on `reader`, behind `cluster_key`.
pub fn router(reader: CertificateReader, cluster_key: Arc<ClusterKeyAuthorization>) -> Router {
    Router::new()
        .route(PATH, post(answer))
        .route_layer(middleware::from_fn_with_state(
            cluster_key,
            require_cluster_key,
        ))
        .with_state(Arc::new(reader))
}

/// Node's `ClusterKeyAuthorization.isAuthorizedServiceMiddleware`.
async fn require_cluster_key(
    State(cluster_key): State<Arc<ClusterKeyAuthorization>>,
    request: Request,
    next: Next,
) -> Response {
    cluster_key.authorize_request(request, next).await
}

fn message(status: StatusCode, text: impl Into<String>) -> Response {
    (status, Json(json!({ "message": text.into() }))).into_response()
}

fn server_error(error: &sqlx::Error) -> Response {
    tracing::error!(%error, "the ingress's certificates could not be read");
    message(StatusCode::INTERNAL_SERVER_ERROR, "Server Error")
}

/// The request's JSON body, or an empty one when it is not JSON, as
/// Express's JSON parser leaves `req.body`.
fn body_of(headers: &HeaderMap, body: &Bytes) -> Value {
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().contains("json"));
    if !is_json {
        return json!({});
    }
    serde_json::from_slice(body).unwrap_or_else(|_| json!({}))
}

fn ndjson(body: Body) -> Response {
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(NDJSON_CONTENT_TYPE),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn answer(
    State(reader): State<Arc<CertificateReader>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = body_of(&headers, &body);
    let set = match CertificateSet::read(&body) {
        Ok(set) => set,
        Err(refusal) => return message(StatusCode::BAD_REQUEST, refusal),
    };
    let etag = read_etag(&body);
    if !etag.is_empty() {
        match reader.etag_of(set).await {
            Ok(current) if current == etag => {
                let last = LastLine {
                    end: true,
                    etag: &etag,
                    unchanged: true,
                    count: 0,
                };
                return ndjson(Body::from(last.line()));
            }
            Ok(_) => {}
            Err(error) => return server_error(&error),
        }
    }
    let lines = match reader.start(set).await {
        Ok(lines) => lines,
        Err(error) => return server_error(&error),
    };
    let state = Some((lines, Sha256::new(), 0_u64, reader));
    let stream = futures::stream::try_unfold(state, move |state| async move {
        let Some((mut lines, mut hash, count, reader)) = state else {
            return Ok(None);
        };
        match lines.next(&reader).await {
            Ok(Some(certificate)) => {
                certificate.add_to_etag(&mut hash);
                let line = certificate.line();
                Ok(Some((line, Some((lines, hash, count + 1, reader)))))
            }
            Ok(None) => {
                let etag = hex::encode(hash.finalize());
                let last = LastLine {
                    end: true,
                    etag: &etag,
                    unchanged: false,
                    count,
                };
                Ok(Some((last.line(), None)))
            }
            Err(error) => {
                let message = format!(
                    "Stopped sending the {} certificates to the ingress after {count} of them.",
                    set.as_str()
                );
                tracing::error!(%error, "{message}");
                Err(std::io::Error::other(error))
            }
        }
    });
    ndjson(Body::from_stream(stream))
}
