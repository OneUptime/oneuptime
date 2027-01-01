//! THE INGRESS'S TLS CERTIFICATES (#12140), `POST /api/ingress/certificates`
//! (`App/API/IngressCertificates.ts`).
//!
//! The ingress's certificate fetch asks here for the certificates nginx
//! serves, with the installation's cluster key, instead of reading them from
//! PostgreSQL itself. The certificates come with their private keys, so only
//! the cluster key opens this route, in the header alone.
//!
//! Two sets, as the ingress's database fallback reads them:
//!   - `primary-host`: the Let's Encrypt certificate of HOST, without its
//!     port, when it has been issued;
//!   - `custom-domains`: each status page's, dashboard's and form's domain
//!     with the certificate its owner uploaded, in that order, and then
//!     every other domain's Let's Encrypt certificate. A domain with an
//!     uploaded certificate is served with it, never with its Let's Encrypt
//!     one. The ACME account key's record is never sent, and neither is a
//!     certificate whose key cannot be read.
//!
//! The answer is one JSON object a line, written as the certificates are
//! read, a batch at a time, so neither side holds them all at once: a
//! domain, its certificate and its key on each line, and on the last line
//! `{ end: true, etag, unchanged, count }`. The ETag is a SHA-256 of what the
//! lines carry. A request that sends the ETag of the set as it still is gets
//! the last line alone, with `unchanged: true`. A read that fails before the
//! first line is an error answer; one that fails after it ends the answer
//! before its last line, which the ingress counts for nothing.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::stream::{self, Stream};
use ou_wire::ExceptionCode;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::answers::{exception_answer, express_body, request_id, unexplained_answer};
use crate::certificates::{
    is_internal_record_domain, AcmeCertificateBatches, CertificateReadError, CertificateRows,
    CustomDomainKind,
};
use crate::text::{domain_of, js_trim};
use crate::AdminState;

/// The Let's Encrypt certificates read at once, as the ingress's database
/// fallback reads them (#12192).
pub const ACME_CERTIFICATES_PER_BATCH: i64 = 500;

/// What a request that names no set it knows is told.
pub const NAME_THE_SET_MESSAGE: &str =
    "Name the set of certificates: primary-host or custom-domains.";

/// The certificates the answer has read and not yet written, at most.
const LINES_AHEAD: usize = 16;

/// A set of certificates the ingress asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngressCertificateSet {
    /// The primary host's certificate.
    PrimaryHost,
    /// Every custom domain's.
    CustomDomains,
}

impl IngressCertificateSet {
    /// How the ingress names the set.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PrimaryHost => "primary-host",
            Self::CustomDomains => "custom-domains",
        }
    }

    /// The set a request names (`IngressCertificates.readSet`).
    pub fn read(body: &Value) -> Result<Self, &'static str> {
        match body.get("set").and_then(Value::as_str) {
            Some("primary-host") => Ok(Self::PrimaryHost),
            Some("custom-domains") => Ok(Self::CustomDomains),
            _ => Err(NAME_THE_SET_MESSAGE),
        }
    }
}

/// The ETag a request sends, or `""` for none (`IngressCertificates.readEtag`).
pub fn read_etag(body: &Value) -> String {
    body.get("etag")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// A certificate, its key and its domain: one line of the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IngressCertificate {
    /// The domain, in lower case: the name of its files.
    pub domain: String,
    /// The certificate and its chain, PEM.
    pub certificate: String,
    /// Its private key, PEM.
    pub key: String,
}

/// The answer's last line.
#[derive(Debug, Serialize)]
struct LastLine<'a> {
    end: bool,
    etag: &'a str,
    unchanged: bool,
    count: u64,
}

/// A line of the answer, as `JSON.stringify` writes it.
fn line_of<T: Serialize>(value: &T) -> Bytes {
    let mut line = serde_json::to_vec(value).unwrap_or_default();
    line.push(b'\n');
    Bytes::from(line)
}

/// What a certificate adds to its set's ETag: its line's values, in order.
pub fn add_to_etag(hash: &mut Sha256, certificate: &IngressCertificate) {
    let values = [
        certificate.domain.as_str(),
        certificate.certificate.as_str(),
        certificate.key.as_str(),
    ];
    hash.update(serde_json::to_vec(&values).unwrap_or_default());
    hash.update(b"\n");
}

/// `HOST` without its port (`HostAddressUtil.stripPort`): a bracketed IPv6
/// address keeps its brackets, one without brackets has no port, and a name
/// or an IPv4 address loses what follows its one `:`.
pub fn strip_port(host_and_port: &str) -> &str {
    let value = js_trim(host_and_port);
    if let Some(end) = value.find(']').filter(|_| value.starts_with('[')) {
        return &value[..=end];
    }
    match (value.find(':'), value.rfind(':')) {
        (Some(first), Some(last)) if first == last => &value[..first],
        _ => value,
    }
}

/// Whether a name is a domain a certificate is ordered for
/// (`Domain.isValidDomain`): labels of letters, digits and hyphens, neither
/// starting nor ending with one, and a last label of 2 to 63 letters.
pub fn is_valid_domain(domain: &str) -> bool {
    let Some((rest, last)) = domain.rsplit_once('.') else {
        return false;
    };
    domain.len() <= 253
        && rest.split('.').all(is_domain_label)
        && (2..=63).contains(&last.len())
        && last.bytes().all(|b| b.is_ascii_alphabetic())
}

/// One label of a domain: 1 to 63 letters, digits and hyphens, neither
/// starting nor ending with a hyphen.
fn is_domain_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

/// The primary host's name, as the app orders its certificate (CoreSSL) and
/// the ingress names its files, or `None` when HOST names no domain.
pub fn primary_hostname(host: &str) -> Option<String> {
    let hostname = strip_port(&js_trim(host).to_lowercase()).to_string();
    Some(hostname).filter(|name| is_valid_domain(name) && !is_internal_record_domain(name))
}

/// Why a set's certificates stopped before their end.
#[derive(Debug, thiserror::Error)]
pub enum IngressSendError {
    /// They could not be read.
    #[error(transparent)]
    Read(#[from] CertificateReadError),
    /// Whoever took them stopped taking them.
    #[error("The ingress closed the connection.")]
    Closed,
}

const LOG_SERVICE: &str = "ingress-certificates";

/// Where a set's certificates go as they are read, and how many went.
#[derive(Debug)]
pub struct CertificateSender {
    to: mpsc::Sender<IngressCertificate>,
    sent: u64,
}

impl CertificateSender {
    /// Certificates for whoever reads `to`.
    pub fn new(to: mpsc::Sender<IngressCertificate>) -> Self {
        Self { to, sent: 0 }
    }

    /// How many certificates went.
    pub fn sent(&self) -> u64 {
        self.sent
    }

    async fn send(&mut self, certificate: IngressCertificate) -> Result<(), IngressSendError> {
        self.to
            .send(certificate)
            .await
            .map_err(|_| IngressSendError::Closed)?;
        self.sent += 1;
        Ok(())
    }
}

/// Hands each certificate of a set on, in the order the ingress writes them
/// (`IngressCertificates.forEachCertificate`).
pub async fn send_certificates(
    rows: &dyn CertificateRows,
    set: IngressCertificateSet,
    host: &str,
    to: &mut CertificateSender,
) -> Result<(), IngressSendError> {
    match set {
        IngressCertificateSet::PrimaryHost => send_primary_host_certificate(rows, host, to).await,
        IngressCertificateSet::CustomDomains => send_custom_domain_certificates(rows, to).await,
    }
}

async fn send_primary_host_certificate(
    rows: &dyn CertificateRows,
    host: &str,
    to: &mut CertificateSender,
) -> Result<(), IngressSendError> {
    let Some(hostname) = primary_hostname(host) else {
        return Ok(());
    };
    let row = rows.acme_certificate_of(&hostname).await?;
    let Some((certificate, key)) = row.and_then(|row| {
        row.certificate
            .filter(|text| !text.is_empty())
            .zip(row.key.filter(|text| !text.is_empty()))
    }) else {
        return Ok(());
    };
    to.send(IngressCertificate {
        domain: hostname,
        certificate,
        key,
    })
    .await
}

/// The uploaded certificates of every kind: a name two kinds hold once, with
/// the last kind's certificate, where the first put it; and every name with
/// an uploaded certificate, whether or not it could be sent.
async fn uploaded_certificates(
    rows: &dyn CertificateRows,
) -> Result<(Vec<IngressCertificate>, HashSet<String>), CertificateReadError> {
    let mut domains = HashSet::new();
    let mut uploaded: Vec<IngressCertificate> = Vec::new();
    let mut position: HashMap<String, usize> = HashMap::new();
    for kind in CustomDomainKind::ALL {
        let mut kind_rows: Vec<(String, Option<String>, Option<String>)> = rows
            .uploaded_certificates(kind)
            .await?
            .into_iter()
            .map(|row| {
                (
                    domain_of(row.full_domain.as_deref()),
                    row.certificate,
                    row.key,
                )
            })
            .filter(|(domain, _, _)| !domain.is_empty())
            .collect();
        // In the same order every time, so the set's ETag changes only with it.
        kind_rows.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
        for (domain, certificate, key) in kind_rows {
            domains.insert(domain.clone());
            let Some((certificate, key)) = certificate
                .filter(|text| !text.is_empty())
                .zip(key.filter(|text| !text.is_empty()))
            else {
                tracing::error!(
                    service = LOG_SERVICE,
                    domain = %domain,
                    "Not sending the uploaded certificate of the {} domain {domain} to the ingress: its certificate or private key could not be read. Check that ENCRYPTION_SECRET is the one it was stored with.",
                    kind.words()
                );
                continue;
            };
            let certificate = IngressCertificate {
                domain: domain.clone(),
                certificate,
                key,
            };
            match position.get(&domain) {
                Some(&at) => uploaded[at] = certificate,
                None => {
                    position.insert(domain, uploaded.len());
                    uploaded.push(certificate);
                }
            }
        }
    }
    Ok((uploaded, domains))
}

async fn send_custom_domain_certificates(
    rows: &dyn CertificateRows,
    to: &mut CertificateSender,
) -> Result<(), IngressSendError> {
    let (uploaded, domains_with_uploaded_certificates) = uploaded_certificates(rows).await?;
    for certificate in uploaded {
        to.send(certificate).await?;
    }
    let mut batches = AcmeCertificateBatches::new(rows, ACME_CERTIFICATES_PER_BATCH);
    while let Some(batch) = batches.next_batch().await? {
        for row in batch {
            let domain = domain_of(row.domain.as_deref());
            if domain.is_empty()
                || is_internal_record_domain(&domain)
                || domains_with_uploaded_certificates.contains(&domain)
            {
                continue;
            }
            // The key is kept encrypted at rest, and one encrypted under
            // another ENCRYPTION_SECRET reads back empty. Sent, it would take
            // the domain off HTTPS: the ingress keeps the files it has.
            let Some((certificate, key)) = row
                .certificate
                .filter(|text| !text.is_empty())
                .zip(row.key.filter(|text| !text.is_empty()))
            else {
                tracing::error!(
                    service = LOG_SERVICE,
                    domain = %domain,
                    "Not sending the Let's Encrypt certificate of {domain} to the ingress: its certificate or private key could not be read. Check that ENCRYPTION_SECRET is the one it was stored with."
                );
                continue;
            };
            to.send(IngressCertificate {
                domain,
                certificate,
                key,
            })
            .await?;
        }
    }
    Ok(())
}

/// Each certificate of a set as it is read, on a task of its own: a reader
/// of the channel, and the read's end.
fn start_reading(
    rows: Arc<dyn CertificateRows>,
    set: IngressCertificateSet,
    host: Arc<str>,
) -> (
    mpsc::Receiver<IngressCertificate>,
    JoinHandle<Result<(), IngressSendError>>,
) {
    let (to, from) = mpsc::channel(LINES_AHEAD);
    let reading = ou_runtime::requests::spawn(async move {
        let mut to = CertificateSender::new(to);
        let sent = send_certificates(rows.as_ref(), set, &host, &mut to).await;
        if let Err(IngressSendError::Closed) = &sent {
            stopped_sending(set, to.sent(), &IngressSendError::Closed.to_string());
        }
        sent
    });
    (from, reading)
}

/// Too late for an error answer: the ingress sees the answer end before its
/// last line.
fn stopped_sending(set: IngressCertificateSet, count: u64, why: &str) {
    tracing::error!(
        service = LOG_SERVICE,
        "Stopped sending the {} certificates to the ingress after {count} of them.",
        set.as_str()
    );
    tracing::error!(service = LOG_SERVICE, "{why}");
}

/// How a read on a task of its own ended.
async fn ended(reading: JoinHandle<Result<(), IngressSendError>>) -> Result<(), String> {
    reading.await.map_err(describe)?.map_err(describe)
}

fn describe(err: impl std::fmt::Display) -> String {
    err.to_string()
}

/// A set's ETag: a SHA-256 of what its lines carry, in their order.
pub async fn etag_of(
    rows: Arc<dyn CertificateRows>,
    set: IngressCertificateSet,
    host: Arc<str>,
) -> Result<String, String> {
    let (mut from, reading) = start_reading(rows, set, host);
    let mut hash = Sha256::new();
    while let Some(certificate) = from.recv().await {
        add_to_etag(&mut hash, &certificate);
    }
    ended(reading).await?;
    Ok(hex::encode(hash.finalize()))
}

/// The certificates a route reads, and the HOST whose certificate is the
/// primary host's.
#[derive(Debug, Clone)]
pub struct IngressCertificatesState {
    /// The certificates' rows.
    pub rows: Arc<dyn CertificateRows>,
    /// `HOST`, as it is set.
    pub host: Arc<str>,
}

fn ndjson_response(body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson; charset=utf-8"),
    );
    // Private keys: never kept by anything between here and the ingress.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// What is left of an answer to write.
struct Answer {
    set: IngressCertificateSet,
    from: mpsc::Receiver<IngressCertificate>,
    reading: Option<JoinHandle<Result<(), IngressSendError>>>,
    first: Option<IngressCertificate>,
    hash: Sha256,
    count: u64,
}

impl Answer {
    fn line(&mut self, certificate: &IngressCertificate) -> Bytes {
        add_to_etag(&mut self.hash, certificate);
        self.count += 1;
        line_of(certificate)
    }

    /// The next piece of the answer, or `None` once it is all written.
    async fn next(mut self) -> Option<(Result<Bytes, std::io::Error>, Self)> {
        if let Some(first) = self.first.take() {
            let line = self.line(&first);
            return Some((Ok(line), self));
        }
        if let Some(certificate) = self.from.recv().await {
            let line = self.line(&certificate);
            return Some((Ok(line), self));
        }
        let reading = self.reading.take()?;
        match ended(reading).await {
            Ok(()) => {
                let etag = hex::encode(self.hash.clone().finalize());
                let last = line_of(&LastLine {
                    end: true,
                    etag: &etag,
                    unchanged: false,
                    count: self.count,
                });
                Some((Ok(last), self))
            }
            Err(err) => {
                stopped_sending(self.set, self.count, &err);
                Some((Err(std::io::Error::other(err)), self))
            }
        }
    }

    fn into_stream(self) -> impl Stream<Item = Result<Bytes, std::io::Error>> {
        stream::unfold(self, Answer::next)
    }
}

/// Answers a request for a set, one line at a time
/// (`IngressCertificates.answer`).
pub async fn answer(
    state: &IngressCertificatesState,
    set: IngressCertificateSet,
    etag: &str,
    request_id: &str,
) -> Response {
    // The set as it still is: the last line alone.
    if !etag.is_empty() {
        match etag_of(Arc::clone(&state.rows), set, Arc::clone(&state.host)).await {
            Ok(current) if current == etag => {
                return ndjson_response(Body::from(line_of(&LastLine {
                    end: true,
                    etag,
                    unchanged: true,
                    count: 0,
                })));
            }
            Ok(_) => {}
            Err(err) => return failed_before_the_first_line(&err, request_id),
        }
    }

    let (mut from, reading) = start_reading(Arc::clone(&state.rows), set, Arc::clone(&state.host));
    // The first line, or the end: whether the answer is the certificates or an error.
    let Some(first) = from.recv().await else {
        return match ended(reading).await {
            Ok(()) => ndjson_response(Body::from(line_of(&LastLine {
                end: true,
                etag: &hex::encode(Sha256::new().finalize()),
                unchanged: false,
                count: 0,
            }))),
            Err(err) => failed_before_the_first_line(&err, request_id),
        };
    };
    let answer = Answer {
        set,
        from,
        reading: Some(reading),
        first: Some(first),
        hash: Sha256::new(),
        count: 0,
    };
    ndjson_response(Body::from_stream(answer.into_stream()))
}

/// A read that failed before anything was written: the app's error handler
/// answers it, as for any error it cannot explain.
fn failed_before_the_first_line(err: &str, request_id: &str) -> Response {
    tracing::error!(service = LOG_SERVICE, "{err}");
    unexplained_answer(request_id)
}

/// `POST /api/ingress/certificates`, behind the cluster key.
pub(crate) async fn handle(
    State(state): State<AdminState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request_id = request_id(&headers);
    let body = match express_body(&headers, &body, &request_id) {
        Ok(body) => body,
        Err(refused) => return refused,
    };
    let set = match IngressCertificateSet::read(&body) {
        Ok(set) => set,
        Err(message) => {
            return exception_answer(ExceptionCode::BadDataException, message, &request_id)
        }
    };
    answer(&state.ingress, set, &read_etag(&body), &request_id)
        .await
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_each_set_as_the_ingress_does() {
        assert_eq!(IngressCertificateSet::PrimaryHost.as_str(), "primary-host");
        assert_eq!(
            IngressCertificateSet::CustomDomains.as_str(),
            "custom-domains"
        );
    }
}
