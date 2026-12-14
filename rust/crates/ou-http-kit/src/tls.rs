//! How a pinned request checks the certificate an HTTPS server presents, and
//! the words Node (OpenSSL) gives a certificate it refuses.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, Der, ServerName, TrustAnchor, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, OtherError, RootCertStore,
    SignatureScheme,
};
use std::fmt::Display;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use thiserror::Error;

/// Whether a pinned request checks the certificate an HTTPS server presents.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CertificateCheck {
    /// It must chain to a web PKI root and name the URL's host, as Node's
    /// `https` agents require unless told otherwise.
    #[default]
    Required,
    /// Any certificate is taken, as Node takes one with `rejectUnauthorized:
    /// false`; the server must still prove it holds the certificate's key.
    /// It is the one request's: the SSRF checks and the pinned addresses
    /// apply all the same.
    Skipped,
}

/// A certificate a pinned request refused, as Node words the refusal: the
/// text of the OpenSSL error it reports, which is the last one its check of
/// the chain found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CertificateProblem {
    /// The server presented one certificate, and it signs itself
    /// (`DEPTH_ZERO_SELF_SIGNED_CERT`).
    #[error("self-signed certificate; if the root CA is installed locally, try running Node.js with --use-system-ca")]
    SelfSigned,
    /// The server presented one certificate, and nothing trusted signed it
    /// (`UNABLE_TO_VERIFY_LEAF_SIGNATURE`).
    #[error("unable to verify the first certificate; if the root CA is installed locally, try running Node.js with --use-system-ca")]
    FirstUnverified,
    /// The chain the server presented ends in a certificate that signs itself
    /// and is not trusted (`SELF_SIGNED_CERT_IN_CHAIN`).
    #[error("self-signed certificate in certificate chain")]
    SelfSignedInChain,
    /// The chain the server presented ends in a certificate nothing trusted
    /// signed (`UNABLE_TO_GET_ISSUER_CERT_LOCALLY`).
    #[error("unable to get local issuer certificate")]
    IssuerUnknown,
    /// A certificate's validity ended (`CERT_HAS_EXPIRED`).
    #[error("certificate has expired")]
    Expired,
    /// A certificate's validity has not begun (`CERT_NOT_YET_VALID`).
    #[error("certificate is not yet valid")]
    NotYetValid,
}

impl CertificateProblem {
    /// Node's code for the refusal (`error.code`), which Node's MCP client
    /// names in its own sentence.
    pub fn code(&self) -> &'static str {
        match self {
            Self::SelfSigned => "DEPTH_ZERO_SELF_SIGNED_CERT",
            Self::FirstUnverified => "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
            Self::SelfSignedInChain => "SELF_SIGNED_CERT_IN_CHAIN",
            Self::IssuerUnknown => "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
            Self::Expired => "CERT_HAS_EXPIRED",
            Self::NotYetValid => "CERT_NOT_YET_VALID",
        }
    }

    /// The problem `error` stands for, if the check below made it one.
    pub(crate) fn of(error: &rustls::Error) -> Option<Self> {
        match error {
            rustls::Error::InvalidCertificate(CertificateError::Other(OtherError(problem))) => {
                problem.downcast_ref::<Self>().copied()
            }
            _ => None,
        }
    }
}

/// The TLS config of a client of its own that checks an HTTPS server's
/// certificate as a pinned request does: against this process's roots (see
/// [`TrustRoots::of_process`]), as `check` says, a refusal being one
/// [`crate::certificate_problem`] finds.
pub fn node_tls_config(check: CertificateCheck) -> Result<ClientConfig, String> {
    client_config(check, TrustRoots::of_process().store())
}

/// The TLS config of a client of its own that trusts only the certificates
/// `ca` (PEM) holds, as Node's `ca` option does: read up to the first that
/// cannot be, as OpenSSL reads them. A `ca` that holds none trusts nothing,
/// and every chain is refused, as Node refuses it.
pub fn node_tls_config_trusting(check: CertificateCheck, ca: &str) -> Result<ClientConfig, String> {
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(
        CertificateDer::pem_slice_iter(ca.as_bytes()).map_while(Result::ok),
    );
    if roots.is_empty() {
        roots.roots.push(NO_ANCHOR);
    }
    client_config(check, Arc::new(roots))
}

/// The TLS config of a client of its own that trusts `roots`, checking an
/// HTTPS server's certificate as [`node_tls_config`] does.
pub fn node_tls_config_with(
    check: CertificateCheck,
    roots: &TrustRoots,
) -> Result<ClientConfig, String> {
    client_config(check, roots.store())
}

/// The certificates a client trusts (see [`node_tls_config_with`] and
/// [`crate::PinnedRequest::send_direct_trusting`]).
#[derive(Debug, Clone)]
pub struct TrustRoots(Arc<RootCertStore>);

impl TrustRoots {
    /// The web PKI roots, which reqwest's own check trusts.
    pub fn web_pki() -> Self {
        static ROOTS: OnceLock<Arc<RootCertStore>> = OnceLock::new();
        Self(Arc::clone(ROOTS.get_or_init(web_pki_roots)))
    }

    /// What Node trusts when started with `--use-openssl-ca`, as Node's
    /// Runner is: the certificates of OpenSSL's store (the file
    /// `SSL_CERT_FILE` names and the directories `SSL_CERT_DIR` name, else
    /// the system's own) and, as `NODE_EXTRA_CA_CERTS` adds them, those of
    /// the PEM file `extra`, read up to the first that cannot be. A store
    /// that holds none trusts nothing, as Node's does. With them, the
    /// warning Node prints when `extra` could not be read through.
    pub fn openssl_store(extra: Option<&Path>) -> (Self, Option<String>) {
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        let (extra, warning) = extra_certificates(extra);
        roots.add_parsable_certificates(extra);
        if roots.is_empty() {
            roots.roots.push(NO_ANCHOR);
        }
        (Self(Arc::new(roots)), warning)
    }

    /// What Node trusts when started without `--use-openssl-ca`, as
    /// OneUptime's app image starts it: the roots it was built with, the web
    /// PKI's, and, as `NODE_EXTRA_CA_CERTS` adds them, the certificates of
    /// the PEM file `extra`, read up to the first that cannot be. With them,
    /// the warning Node prints when `extra` could not be read through.
    pub fn web_pki_and(extra: Option<&Path>) -> (Self, Option<String>) {
        let (extra, warning) = extra_certificates(extra);
        (Self(web_pki_roots_and(extra)), warning)
    }

    /// This process's: [`TrustRoots::web_pki_and`] the file
    /// `NODE_EXTRA_CA_CERTS` names. The file is read once, the first time a
    /// client asks, as Node reads it once, as it starts; its warning, if it
    /// could not be read through, is logged then.
    pub fn of_process() -> Self {
        Self(Arc::clone(&process_trust().roots))
    }

    /// The certificates, for a TLS client of its own.
    pub fn store(&self) -> Arc<RootCertStore> {
        Arc::clone(&self.0)
    }
}

/// `builder`, trusting this process's roots (see [`TrustRoots::of_process`]),
/// as every HTTPS client of Node's that names no `ca` trusts them: reqwest's
/// own, the web PKI's, and the certificates of the file `NODE_EXTRA_CA_CERTS`
/// names.
pub fn trusting_process_roots(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    process_trust()
        .extra
        .iter()
        .filter_map(|certificate| reqwest::Certificate::from_der(certificate).ok())
        .fold(builder, reqwest::ClientBuilder::add_root_certificate)
}

/// `builder`, trusting the certificates of the PEM `bundle` alone, read up to
/// the first that cannot be, as a client of Node's given `bundle` as its `ca`
/// trusts them: in place of this process's roots, the web PKI's and
/// `NODE_EXTRA_CA_CERTS`'s alike. A bundle that holds none trusts nothing.
pub fn trusting_only(builder: reqwest::ClientBuilder, bundle: &[u8]) -> reqwest::ClientBuilder {
    pem_certificates(bundle)
        .0
        .iter()
        .filter_map(|certificate| reqwest::Certificate::from_der(certificate).ok())
        .fold(
            builder.tls_built_in_root_certs(false),
            reqwest::ClientBuilder::add_root_certificate,
        )
}

/// The certificates the file `NODE_EXTRA_CA_CERTS` names adds to this
/// process's roots (see [`TrustRoots::of_process`]), as PEM, for a client that
/// takes them so beside the web PKI's: sqlx's `ssl_root_cert_from_pem`. `None`
/// when it adds none.
pub fn process_extra_certificates_pem() -> Option<Vec<u8>> {
    let extra = &process_trust().extra;
    if extra.is_empty() {
        return None;
    }
    let mut pem = String::new();
    for certificate in extra {
        pem.push_str("-----BEGIN CERTIFICATE-----\n");
        let encoded = STANDARD.encode(certificate);
        for line in encoded.as_bytes().chunks(64) {
            pem.push_str(&String::from_utf8_lossy(line));
            pem.push('\n');
        }
        pem.push_str("-----END CERTIFICATE-----\n");
    }
    Some(pem.into_bytes())
}

/// What this process trusts, as the environment says: read once.
struct ProcessTrust {
    /// The web PKI's roots and the extra certificates.
    roots: Arc<RootCertStore>,
    /// The extra certificates alone.
    extra: Vec<CertificateDer<'static>>,
}

fn process_trust() -> &'static ProcessTrust {
    static TRUST: OnceLock<ProcessTrust> = OnceLock::new();
    TRUST.get_or_init(|| {
        let file = std::env::var_os("NODE_EXTRA_CA_CERTS")
            .filter(|file| !file.is_empty())
            .map(PathBuf::from);
        let (extra, warning) = extra_certificates(file.as_deref());
        if let Some(warning) = warning {
            tracing::warn!("{warning}");
        }
        ProcessTrust {
            roots: web_pki_roots_and(extra.clone()),
            extra,
        }
    })
}

/// The certificates of the PEM file `extra`, as Node reads
/// `NODE_EXTRA_CA_CERTS`'s, and the warning Node prints when it could not be
/// read through.
fn extra_certificates(extra: Option<&Path>) -> (Vec<CertificateDer<'static>>, Option<String>) {
    let Some(path) = extra else {
        return (Vec::new(), None);
    };
    let (certificates, failure) = read_extra_certificates(path);
    let warning = failure.map(|reason| {
        format!(
            "Warning: Ignoring extra certs from `{}`, load failed: {reason}",
            path.display()
        )
    });
    (certificates, warning)
}

/// The certificates of the PEM file `path`, read as Node reads
/// `NODE_EXTRA_CA_CERTS`'s, up to the first that cannot be, and why that one
/// could not, in OpenSSL's words. A directory reads as a file with none.
fn read_extra_certificates(path: &Path) -> (Vec<CertificateDer<'static>>, Option<String>) {
    match std::fs::read(path) {
        Ok(pem) => {
            let (certificates, reason) = pem_certificates(&pem);
            (certificates, reason.map(str::to_string))
        }
        Err(error) if error.kind() == io::ErrorKind::IsADirectory => (Vec::new(), None),
        Err(error) => (Vec::new(), Some(system_error(&error))),
    }
}

/// The certificates of `pem`, read as OpenSSL reads PEM, up to the first that
/// cannot be, and why that one could not, in OpenSSL's words.
fn pem_certificates(pem: &[u8]) -> (Vec<CertificateDer<'static>>, Option<&'static str>) {
    let mut certificates = Vec::new();
    // Each is taken only if a store would take it as a root.
    let mut taken = RootCertStore::empty();
    for item in CertificateDer::pem_slice_iter(pem) {
        let reason = match item {
            Ok(certificate) => match taken.add(certificate.clone()) {
                Ok(()) => {
                    certificates.push(certificate);
                    continue;
                }
                Err(_) => "error:0488000D:PEM routines::ASN1 lib",
            },
            Err(pem::Error::Base64Decode(_)) => "error:04800064:PEM routines::bad base64 decode",
            Err(pem::Error::MissingSectionEnd { .. }) => {
                "error:04800066:PEM routines::bad end line"
            }
            // A line OpenSSL does not take for a certificate's start: what
            // follows is not read, and nothing is said.
            Err(_) => return (certificates, None),
        };
        return (certificates, Some(reason));
    }
    (certificates, None)
}

/// OpenSSL's words for a file it could not open: its system error, with the
/// operating system's own.
fn system_error(error: &io::Error) -> String {
    let code = error.raw_os_error().unwrap_or_default().unsigned_abs();
    let words = error.to_string();
    let words = words.split(" (os error").next().unwrap_or_default();
    format!("error:{:08X}:system library::{words}", 0x8000_0000 | code)
}

/// A trust anchor no chain ends at, for a store that trusts nothing (one
/// rustls would refuse to check against): no certificate is issued by a
/// name that is one byte long.
const NO_ANCHOR: TrustAnchor<'static> = TrustAnchor {
    subject: Der::from_slice(&[0xff]),
    subject_public_key_info: Der::from_slice(&[0xff]),
    name_constraints: None,
};

/// A certificate that does not name the host it was asked for, worded as
/// Node's `tls.checkServerIdentity` words it. A certificate that names its
/// host in its Common Name alone is refused (rustls reads no Common Name),
/// where Node takes it; it is worded as one that names no host.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("Hostname/IP does not match certificate's altnames: {reason}")]
pub struct NameMismatch {
    reason: String,
}

impl NameMismatch {
    /// Node's code for the refusal (`error.code`).
    pub const CODE: &'static str = "ERR_TLS_CERT_ALTNAME_INVALID";

    /// The mismatch `error` is, if it is one: what the host was asked as,
    /// and the names the certificate gave, as webpki lists them.
    pub(crate) fn of(error: &rustls::Error) -> Option<Self> {
        let rustls::Error::InvalidCertificate(CertificateError::NotValidForNameContext {
            expected,
            presented,
        }) = error
        else {
            return None;
        };
        let names: Vec<AltName> = presented.iter().map(|name| AltName::read(name)).collect();
        let host = expected.to_str();
        let reason = match expected {
            ServerName::IpAddress(_) => {
                let ips: Vec<String> = names.iter().filter_map(AltName::ip).collect();
                format!("IP: {host} is not in the cert's list: {}", ips.join(", "))
            }
            _ if names.iter().any(AltName::is_dns) => {
                let altnames: Vec<String> = names.iter().map(AltName::openssl).collect();
                format!(
                    "Host: {}. is not in the cert's altnames: {}",
                    host.strip_suffix('.').unwrap_or(&host),
                    altnames.join(", ")
                )
            }
            _ => "Cert does not contain a DNS name".to_string(),
        };
        Some(Self { reason })
    }
}

/// A name a certificate gives for its server, read from webpki's words for
/// it (`DnsName("a")`, `IpAddress(10.0.0.1)`, ...).
#[derive(Debug)]
enum AltName {
    Dns(String),
    Ip(IpAddr),
    /// One Node words other than by DNS or IP, as OpenSSL words it where
    /// webpki's words say enough (a URI), else as webpki words it.
    Other(String),
}

impl AltName {
    fn read(words: &str) -> Self {
        let quoted = |prefix: &str| {
            words
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix("\")"))
                .map(str::to_string)
        };
        let ip = words
            .strip_prefix("IpAddress(")
            .and_then(|rest| rest.strip_suffix(')'))
            .and_then(|ip| ip.parse().ok());
        match (
            quoted("DnsName(\""),
            ip,
            quoted("UniformResourceIdentifier(\""),
        ) {
            (Some(name), _, _) => Self::Dns(name),
            (_, Some(ip), _) => Self::Ip(ip),
            (_, _, Some(uri)) => Self::Other(format!("URI:{uri}")),
            _ => Self::Other(words.to_string()),
        }
    }

    fn is_dns(&self) -> bool {
        matches!(self, Self::Dns(_))
    }

    /// An IP address as Node lists one it compares (`canonicalizeIP`).
    fn ip(&self) -> Option<String> {
        match self {
            Self::Ip(ip) => Some(ip.to_string()),
            _ => None,
        }
    }

    /// As OpenSSL lists it in a certificate's `subjectaltname`.
    fn openssl(&self) -> String {
        match self {
            Self::Dns(name) => format!("DNS:{name}"),
            Self::Ip(IpAddr::V4(ip)) => format!("IP Address:{ip}"),
            Self::Ip(IpAddr::V6(ip)) => {
                let groups: Vec<String> = ip
                    .segments()
                    .iter()
                    .map(|group| format!("{group:X}"))
                    .collect();
                format!("IP Address:{}", groups.join(":"))
            }
            Self::Other(words) => words.clone(),
        }
    }
}

/// The roots reqwest's own rustls check trusts.
fn web_pki_roots() -> Arc<RootCertStore> {
    web_pki_roots_and(Vec::new())
}

/// The web PKI's roots and `extra`, each of which a store takes.
fn web_pki_roots_and(extra: Vec<CertificateDer<'static>>) -> Arc<RootCertStore> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots.add_parsable_certificates(extra);
    Arc::new(roots)
}

/// The TLS config of one pinned request: reqwest's own (every TLS version
/// rustls has, ALPN `http/1.1`) on aws-lc-rs, the workspace's crypto provider,
/// checking certificates against `roots` as `check` says.
pub(crate) fn client_config(
    check: CertificateCheck,
    roots: Arc<RootCertStore>,
) -> Result<ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let web_pki = WebPkiServerVerifier::builder_with_provider(roots, Arc::clone(&provider))
        .build()
        .map_err(setup_error)?;
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(rustls::ALL_VERSIONS)
        .map_err(setup_error)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NodeCertificateCheck { web_pki, check }))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Why a TLS config could not be made.
fn setup_error(error: impl Display) -> String {
    format!("TLS could not be set up: {error}")
}

/// reqwest's web PKI check, keeping what OpenSSL would say of a chain it
/// refuses; or, for [`CertificateCheck::Skipped`], no check of the chain.
#[derive(Debug)]
struct NodeCertificateCheck {
    web_pki: Arc<WebPkiServerVerifier>,
    check: CertificateCheck,
}

impl ServerCertVerifier for NodeCertificateCheck {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self.check == CertificateCheck::Skipped {
            return Ok(ServerCertVerified::assertion());
        }
        self.web_pki
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
            .map_err(|error| match problem(&error, end_entity, intermediates) {
                Some(problem) => rustls::Error::InvalidCertificate(CertificateError::Other(
                    OtherError(Arc::new(problem)),
                )),
                None => error,
            })
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.web_pki.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.web_pki.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.web_pki.supported_verify_schemes()
    }
}

/// What OpenSSL would report for `error`, where Node's words are not rustls's.
/// webpki, like OpenSSL's last word, puts a certificate's validity dates
/// before whether anything trusted signed it.
fn problem(
    error: &rustls::Error,
    end_entity: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
) -> Option<CertificateProblem> {
    match error {
        rustls::Error::InvalidCertificate(
            CertificateError::Expired | CertificateError::ExpiredContext { .. },
        ) => Some(CertificateProblem::Expired),
        rustls::Error::InvalidCertificate(
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. },
        ) => Some(CertificateProblem::NotYetValid),
        rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer) => {
            Some(untrusted_chain(end_entity, intermediates))
        }
        _ => None,
    }
}

/// Why OpenSSL refuses a chain nothing trusted signed: it follows the
/// certificates presented up from the server's own, each to the one named as
/// its issuer, and words the refusal by where that stops.
fn untrusted_chain(
    end_entity: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
) -> CertificateProblem {
    let mut unused: Vec<Names<'_>> = intermediates
        .iter()
        .filter_map(|cert| Names::of(cert))
        .collect();
    let mut top = Names::of(end_entity);
    let mut length = 1;
    while let Some(issuer) = top
        .filter(|names| !names.self_issued())
        .and_then(|names| take_issuer(&mut unused, names.issuer))
    {
        top = Some(issuer);
        length += 1;
    }
    match (length, top.is_some_and(Names::self_issued)) {
        (1, true) => CertificateProblem::SelfSigned,
        (1, false) => CertificateProblem::FirstUnverified,
        (_, true) => CertificateProblem::SelfSignedInChain,
        (_, false) => CertificateProblem::IssuerUnknown,
    }
}

/// Takes from `unused` the certificate whose subject is `issuer`, if any.
fn take_issuer<'a>(unused: &mut Vec<Names<'a>>, issuer: &[u8]) -> Option<Names<'a>> {
    let at = unused.iter().position(|names| names.subject == issuer)?;
    Some(unused.swap_remove(at))
}

/// A certificate's issuer and subject, each as the DER of the name.
#[derive(Debug, Clone, Copy)]
struct Names<'a> {
    issuer: &'a [u8],
    subject: &'a [u8],
}

impl<'a> Names<'a> {
    /// Read from a certificate's DER, `Certificate ::= SEQUENCE {
    /// tbsCertificate SEQUENCE { version [0] OPTIONAL, serialNumber,
    /// signature, issuer, validity, subject, ... }, ... }`.
    fn of(der: &'a [u8]) -> Option<Self> {
        let (certificate, _) = der_contents(der)?;
        let (tbs, _) = der_contents(certificate)?;
        // Every version but the first says which it is, first.
        let serial = match tbs.first() {
            Some(0xa0) => der_split(tbs)?.1,
            _ => tbs,
        };
        let (_, signature) = der_split(serial)?;
        let (_, issuer) = der_split(signature)?;
        let (issuer, validity) = der_split(issuer)?;
        let (_, subject) = der_split(validity)?;
        let (subject, _) = der_split(subject)?;
        Some(Self { issuer, subject })
    }

    fn self_issued(self) -> bool {
        self.issuer == self.subject
    }
}

/// The first DER element of `input`, whole, and what follows it.
fn der_split(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let (header, length) = der_header(input)?;
    let end = header.checked_add(length)?;
    (end <= input.len()).then(|| input.split_at(end))
}

/// The contents of the first DER element of `input`, and what follows it.
fn der_contents(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let (header, _) = der_header(input)?;
    let (element, rest) = der_split(input)?;
    Some((&element[header..], rest))
}

/// The length of the first DER element's tag and length octets, and of its
/// contents.
fn der_header(input: &[u8]) -> Option<(usize, usize)> {
    let first = *input.get(1)?;
    if first < 0x80 {
        return Some((2, usize::from(first)));
    }
    let count = usize::from(first & 0x7f);
    let length = input
        .get(2..2 + count)?
        .iter()
        .try_fold(0usize, |length, &octet| {
            length.checked_mul(256)?.checked_add(usize::from(octet))
        })?;
    Some((2 + count, length))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A DER element: `tag`, the length of `contents`, then `contents`.
    fn der(tag: u8, contents: &[u8]) -> Vec<u8> {
        let length = contents.len().to_be_bytes();
        let significant = length.iter().skip_while(|&&octet| octet == 0).count();
        let mut element = vec![tag];
        match contents.len() {
            0..=0x7f => element.extend_from_slice(&length[length.len() - 1..]),
            _ => {
                element.push(0x80 | significant as u8);
                element.extend_from_slice(&length[length.len() - significant..]);
            }
        }
        element.extend_from_slice(contents);
        element
    }

    /// A name holding only a common name.
    fn name(common_name: &str) -> Vec<u8> {
        let attribute = [
            der(0x06, &[0x55, 0x04, 0x03]),
            der(0x0c, common_name.as_bytes()),
        ];
        der(0x30, &der(0x31, &der(0x30, &attribute.concat())))
    }

    /// A certificate's DER, as much of it as the chain's words need: version 3,
    /// or 1 if `first_version`.
    fn certificate(issuer: &str, subject: &str, first_version: bool) -> CertificateDer<'static> {
        let mut tbs = Vec::new();
        if !first_version {
            tbs.extend(der(0xa0, &der(0x02, &[2])));
        }
        tbs.extend(der(0x02, &[1]));
        tbs.extend(der(
            0x30,
            &der(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]),
        ));
        tbs.extend(name(issuer));
        tbs.extend(der(0x30, &[]));
        tbs.extend(name(subject));
        let signed = [der(0x30, &tbs), der(0x30, &[]), der(0x03, &[0])];
        CertificateDer::from(der(0x30, &signed.concat()))
    }

    #[test]
    fn a_chain_is_followed_by_its_names_as_openssl_follows_it() {
        let long = "a name long enough for its element to need a long-form length".repeat(3);
        let leaf = certificate("Intermediate", &long, false);
        let intermediate = certificate("Root", "Intermediate", false);
        let first_version_root = certificate("Root", "Root", true);
        let garbage = CertificateDer::from(vec![0x30, 0x05, 0x01]);
        // A length no machine word holds.
        let overflowing = CertificateDer::from([vec![0x30, 0x89], vec![0xff; 9]].concat());
        let cases = [
            (
                certificate(&long, &long, false),
                vec![],
                CertificateProblem::SelfSigned,
            ),
            (leaf.clone(), vec![], CertificateProblem::FirstUnverified),
            (
                leaf.clone(),
                vec![garbage.clone()],
                CertificateProblem::FirstUnverified,
            ),
            (
                leaf.clone(),
                vec![intermediate.clone()],
                CertificateProblem::IssuerUnknown,
            ),
            (
                leaf.clone(),
                vec![
                    garbage,
                    overflowing,
                    first_version_root,
                    intermediate.clone(),
                ],
                CertificateProblem::SelfSignedInChain,
            ),
            (
                // Two that name each other as issuer: each is followed once.
                leaf,
                vec![intermediate, certificate("Intermediate", "Root", false)],
                CertificateProblem::IssuerUnknown,
            ),
        ];
        for (end_entity, intermediates, expected) in cases {
            assert_eq!(untrusted_chain(&end_entity, &intermediates), expected);
        }
    }
}
