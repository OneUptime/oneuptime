//! The TLS of the server and the probe: OpenSSL, through `ou-tls`.

use super::{
    CertificateCheck, CertificateProblem, Failure, PresentedCertificate, TlsOptions, Version,
};
use crate::proxy::ProxyConfig;
use ou_tls::{ChainProblem, Check, Identity, Options, TlsError};
use rustls::pki_types::CertificateDer;
use std::error::Error as StdError;
use std::io;
use std::path::Path;
use tokio::io::{AsyncRead, AsyncWrite};

pub use ou_tls::NameMismatch;

pub(super) type Client = ou_tls::Connector;
pub(super) type Stream<S> = ou_tls::TlsStream<S>;
pub(super) type Roots = ou_tls::Roots;
/// What reqwest, sqlx and fred take.
pub(super) type Connector = native_tls::TlsConnector;

pub(super) const IS_NAMED_BY_THE_URL: bool = false;

pub(super) fn connector(client: &Client) -> Connector {
    client.clone().into()
}

pub(super) fn onto(client: &Client, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    let proxies = ProxyConfig::of_process().all();
    builder.use_preconfigured_tls(connector(client).through(&proxies))
}

pub(super) fn client(
    check: CertificateCheck,
    roots: &Roots,
    options: &TlsOptions,
) -> Result<Client, String> {
    let only = options.ca_pems.as_ref().map(|pems| {
        let read = pems.iter().flat_map(|pem| read_pem(pem.as_bytes()));
        and(&of_pem(&[]), read)
    });
    let (min, max) = options.versions()?;
    let options = Options {
        check: match check {
            CertificateCheck::Required => Check::Required,
            CertificateCheck::Skipped => Check::Skipped,
        },
        identity: match options.client_pems()? {
            Some((certificates, key)) => {
                let passphrase = options.passphrase.as_deref();
                let read = Identity::from_pem(certificates.as_bytes(), key.as_bytes(), passphrase);
                Some(read.map_err(words)?)
            }
            None => None,
        },
        ciphers: options.ciphers.clone(),
        min_version: Some(version(min)),
        max_version: Some(version(max)),
        alpn: options.offered(),
        server_name: options.servername.clone(),
        ..Options::default()
    };
    Client::new(only.as_ref().unwrap_or(roots), options).map_err(words)
}

/// OpenSSL has no version before TLS 1.0.
fn version(version: Version) -> ou_tls::Version {
    match version {
        Version::Ssl3 | Version::Tls10 => ou_tls::Version::Tls10,
        Version::Tls11 => ou_tls::Version::Tls11,
        Version::Tls12 => ou_tls::Version::Tls12,
        Version::Tls13 => ou_tls::Version::Tls13,
    }
}

fn words(error: TlsError) -> String {
    error.to_string()
}

pub(super) fn offering(client: &Client, protocols: Vec<Vec<u8>>) -> Result<Client, String> {
    client.offering(protocols).map_err(words)
}

pub(super) async fn connect<S>(client: &Client, host: &str, stream: S) -> io::Result<Stream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    client.connect(host, stream).await
}

pub(super) fn presented<S>(stream: &Stream<S>) -> PresentedCertificate {
    let certificates = stream.session().certificates();
    PresentedCertificate {
        chain: certificates.into_iter().map(CertificateDer::from).collect(),
        authorization_error: (stream.problem())
            .map(|problem| problem.code().unwrap_or_else(|| problem.to_string())),
    }
}

pub(super) fn alpn<S>(stream: &Stream<S>) -> Option<&[u8]> {
    stream.session().alpn()
}

pub(super) fn web_pki() -> Roots {
    Roots::public()
}

pub(super) fn of_process() -> Roots {
    Roots::of_process()
}

pub(super) fn check_of_process() -> CertificateCheck {
    match Check::of_process() {
        Check::Skipped => CertificateCheck::Skipped,
        Check::Required | Check::ChainOnly => CertificateCheck::Required,
    }
}

pub(super) fn of_pem(pem: &[u8]) -> Roots {
    Roots::of_pem(pem)
}

pub(super) fn and(
    roots: &Roots,
    extra: impl IntoIterator<Item = CertificateDer<'static>>,
) -> Roots {
    let extra: Vec<CertificateDer<'static>> = extra.into_iter().collect();
    roots.with_der(extra.iter().map(AsRef::as_ref))
}

pub(super) fn and_file(roots: &Roots, path: &Path) -> (Roots, Option<String>) {
    roots.with_file(path)
}

pub(super) fn len(roots: &Roots) -> usize {
    roots.len()
}

pub(super) fn read_pem(pem: &[u8]) -> Vec<CertificateDer<'static>> {
    let read = of_pem(pem).der();
    read.into_iter().map(CertificateDer::from).collect()
}

/// `native-tls` here is the workspace's own: it trusts this process's roots by itself.
pub(super) fn trusting_process_roots(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    builder
}

pub(super) fn inside<'a>(
    error: &'a (dyn StdError + 'static),
) -> Option<&'a (dyn StdError + 'static)> {
    let error: &io::Error = error.downcast_ref::<native_tls::Error>()?.get_ref();
    Some(error)
}

pub(super) fn is_of_tls(error: &(dyn StdError + 'static)) -> bool {
    error.is::<native_tls::Error>()
}

pub(super) fn failure(cause: &(dyn StdError + 'static)) -> Option<Failure> {
    cause.downcast_ref::<TlsError>().map(known)
}

pub(super) fn failure_of_a_proxy(cause: &(dyn StdError + 'static)) -> Option<Failure> {
    let error = cause.downcast_ref::<native_tls::ProxyError>()?;
    Some(known(error.get_ref()))
}

fn known(error: &TlsError) -> Failure {
    match error {
        TlsError::Certificate(found) => Failure::Certificate(problem(*found)),
        TlsError::Name(mismatch) => Failure::Name(mismatch.clone()),
        other => Failure::Other {
            code: other.code(),
            words: other.to_string(),
        },
    }
}

fn problem(found: ChainProblem) -> CertificateProblem {
    [
        CertificateProblem::SelfSigned,
        CertificateProblem::FirstUnverified,
        CertificateProblem::SelfSignedInChain,
        CertificateProblem::IssuerUnknown,
        CertificateProblem::Expired,
        CertificateProblem::NotYetValid,
    ]
    .into_iter()
    .find(|known| known.code() == found.code())
    .unwrap_or(CertificateProblem::Other {
        code: found.code(),
        words: found.words(),
    })
}
