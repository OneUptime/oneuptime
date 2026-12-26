//! The TLS of the agent and the CLI: rustls, with the words Node (OpenSSL) gives a certificate
//! it refuses.

use super::{
    CertificateCheck, CertificateProblem, Failure, PresentedCertificate, TlsOptions, Version,
};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, Der, PrivateKeyDer, ServerName, TrustAnchor, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, OtherError, RootCertStore,
    SignatureScheme, SupportedCipherSuite, SupportedProtocolVersion,
};
use std::error::Error as StdError;
use std::fmt::Display;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// What reqwest and fred take.
pub(super) type Connector = ClientConfig;

/// The certificates trusted. A store of rustls's holds one at least, or no check can be made
/// with it: one that is to trust nothing has [`NO_ANCHOR`].
pub(super) type Roots = Arc<RootCertStore>;

#[derive(Debug, Clone)]
pub(super) struct Client {
    config: Arc<ClientConfig>,
    verifier: Arc<NodeCertificateCheck>,
}

/// A connection, and what is needed to say what the server presented.
#[derive(Debug)]
pub(super) struct Stream<S> {
    stream: tokio_rustls::client::TlsStream<S>,
    verifier: Arc<NodeCertificateCheck>,
    host: ServerName<'static>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Stream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Stream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

pub(super) const IS_NAMED_BY_THE_URL: bool = true;

pub(super) fn connector(client: &Client) -> Connector {
    (*client.config).clone()
}

pub(super) fn onto(client: &Client, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    builder.use_preconfigured_tls(connector(client))
}

/// A client on aws-lc-rs, the workspace's crypto provider, with the versions, ciphers,
/// certificate and names `options` ask for.
pub(super) fn client(
    check: CertificateCheck,
    roots: &Roots,
    options: &TlsOptions,
) -> Result<Client, String> {
    let roots = options.ca_pems.as_ref().map_or_else(
        || Arc::clone(roots),
        |pems| {
            let read = pems
                .iter()
                .flat_map(|pem| pem_certificates(pem.as_bytes()).0);
            trusting(RootCertStore::empty(), read)
        },
    );
    let (min, max) = options.versions()?;
    let mut versions: Vec<&'static SupportedProtocolVersion> = [
        (Version::Tls13, &rustls::version::TLS13),
        (Version::Tls12, &rustls::version::TLS12),
    ]
    .into_iter()
    .filter(|(version, _)| (min..=max).contains(version))
    .map(|(_, version)| version)
    .collect();
    if versions.is_empty() {
        return Err(
            "No supported TLS protocol versions match minVersion/maxVersion (only TLSv1.2 and TLSv1.3 are supported)"
                .to_string(),
        );
    }

    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    if let Some(ciphers) = &options.ciphers {
        provider.cipher_suites = filter_cipher_suites(&provider.cipher_suites, ciphers)?;
        versions.retain(|version| {
            let suites = &provider.cipher_suites;
            suites.iter().any(|suite| suite.version() == *version)
        });
        if versions.is_empty() {
            return Err("no cipher match".to_string());
        }
    }
    let provider = Arc::new(provider);

    // An address is no name to ask for (RFC 6066): the certificate is checked
    // against it all the same, whatever the server was dialled as.
    let address = match options.servername.as_deref() {
        Some(name) if !name.is_empty() => match name.parse::<IpAddr>() {
            Ok(ip) => Some(ServerName::IpAddress(ip.into())),
            Err(_) => {
                ServerName::try_from(name)
                    .map_err(|err| format!("Invalid TLS servername '{name}': {err}"))?;
                None
            }
        },
        _ => None,
    };
    let asks_for_no_name = options.servername.as_deref() == Some("") || address.is_some();
    let verifier = Arc::new(NodeCertificateCheck {
        web_pki: WebPkiServerVerifier::builder_with_provider(roots, Arc::clone(&provider))
            .build()
            .map_err(setup_error)?,
        check,
        address,
    });

    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&versions)
        .map_err(setup_error)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::clone(&verifier) as Arc<dyn ServerCertVerifier>);
    let mut config = match options.client_pems()? {
        Some((certificates, keys)) => {
            let (chain, key) = client_identity(&certificates, &keys)?;
            builder
                .with_client_auth_cert(chain, key)
                .map_err(setup_error)?
        }
        None => builder.with_no_client_auth(),
    };
    config.alpn_protocols = options.offered();
    config.enable_sni = !asks_for_no_name;
    Ok(Client {
        config: Arc::new(config),
        verifier,
    })
}

pub(super) fn offering(client: &Client, protocols: Vec<Vec<u8>>) -> Result<Client, String> {
    let mut config = (*client.config).clone();
    config.alpn_protocols = protocols;
    Ok(Client {
        config: Arc::new(config),
        verifier: Arc::clone(&client.verifier),
    })
}

pub(super) async fn connect<S>(client: &Client, host: &str, stream: S) -> io::Result<Stream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let bare = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    let host = ServerName::try_from(bare.to_string())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let connector = tokio_rustls::TlsConnector::from(Arc::clone(&client.config));
    Ok(Stream {
        stream: connector.connect(host.clone(), stream).await?,
        verifier: Arc::clone(&client.verifier),
        host,
    })
}

pub(super) fn presented<S>(stream: &Stream<S>) -> PresentedCertificate {
    let (_, connection) = stream.stream.get_ref();
    let Some((own, others)) = connection.peer_certificates().and_then(<[_]>::split_first) else {
        return PresentedCertificate::default();
    };
    let refusal = stream.verifier.refusal(own, others, &stream.host);
    PresentedCertificate {
        chain: std::iter::once(own)
            .chain(others)
            .map(|certificate| certificate.clone().into_owned())
            .collect(),
        authorization_error: refusal.map(|error| authorization_error(&error, own, others)),
    }
}

pub(super) fn alpn<S>(stream: &Stream<S>) -> Option<&[u8]> {
    stream.stream.get_ref().1.alpn_protocol()
}

pub(super) fn web_pki() -> Roots {
    static ROOTS: OnceLock<Roots> = OnceLock::new();
    Arc::clone(ROOTS.get_or_init(|| {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Arc::new(roots)
    }))
}

/// This process's roots, and those of them the file `NODE_EXTRA_CA_CERTS` adds.
fn process_trust() -> &'static (Roots, Vec<CertificateDer<'static>>) {
    static TRUST: OnceLock<(Roots, Vec<CertificateDer<'static>>)> = OnceLock::new();
    TRUST.get_or_init(|| {
        let file = std::env::var_os("NODE_EXTRA_CA_CERTS").filter(|file| !file.is_empty());
        let (extra, warning) = file.map_or_else(Default::default, |file| {
            extra_certificates(&PathBuf::from(file))
        });
        if let Some(warning) = warning {
            tracing::warn!("{warning}");
        }
        (and(&web_pki(), extra.clone()), extra)
    })
}

pub(super) fn of_process() -> Roots {
    Arc::clone(&process_trust().0)
}

/// As `ou_tls::Check::of_process` reads it for the server and the probe.
pub(super) fn check_of_process() -> CertificateCheck {
    static PROCESS: OnceLock<CertificateCheck> = OnceLock::new();
    *PROCESS.get_or_init(|| match std::env::var_os("NODE_TLS_REJECT_UNAUTHORIZED") {
        Some(set) if set == "0" => CertificateCheck::Skipped,
        _ => CertificateCheck::Required,
    })
}

pub(super) fn trusting_process_roots(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    process_trust()
        .1
        .iter()
        .filter_map(|certificate| reqwest::Certificate::from_der(certificate).ok())
        .fold(builder, reqwest::ClientBuilder::add_root_certificate)
}

/// A store of `certificates` after those it has. Without any, it trusts nothing.
fn trusting(
    mut store: RootCertStore,
    certificates: impl IntoIterator<Item = CertificateDer<'static>>,
) -> Roots {
    store.add_parsable_certificates(certificates);
    if store.is_empty() {
        store.roots.push(NO_ANCHOR);
    }
    Arc::new(store)
}

pub(super) fn of_pem(pem: &[u8]) -> Roots {
    trusting(RootCertStore::empty(), read_pem(pem))
}

pub(super) fn and(
    roots: &Roots,
    extra: impl IntoIterator<Item = CertificateDer<'static>>,
) -> Roots {
    trusting((**roots).clone(), extra)
}

pub(super) fn and_file(roots: &Roots, path: &Path) -> (Roots, Option<String>) {
    let (extra, warning) = extra_certificates(path);
    (and(roots, extra), warning)
}

pub(super) fn len(roots: &Roots) -> usize {
    let anchors = roots.roots.iter();
    anchors
        .filter(|anchor| anchor.subject != NO_ANCHOR.subject)
        .count()
}

pub(super) fn read_pem(pem: &[u8]) -> Vec<CertificateDer<'static>> {
    pem_certificates(pem).0
}

/// The certificates of the PEM file `path`, as Node reads
/// `NODE_EXTRA_CA_CERTS`'s, and the warning Node prints when it could not be
/// read through.
fn extra_certificates(path: &Path) -> (Vec<CertificateDer<'static>>, Option<String>) {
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

/// Filters rustls cipher suites using an OpenSSL or IANA cipher list string.
fn filter_cipher_suites(
    available: &[SupportedCipherSuite],
    spec: &str,
) -> Result<Vec<SupportedCipherSuite>, String> {
    let tokens: Vec<&str> = spec
        .split([':', ',', ' '])
        .map(str::trim)
        .filter(|tok| !tok.is_empty())
        .collect();
    if tokens.is_empty() {
        return Err("no cipher match".to_string());
    }

    let has_positive = tokens
        .iter()
        .any(|tok| !tok.starts_with('!') && !tok.starts_with('-') && !tok.starts_with('+'));
    let mut selected: Vec<SupportedCipherSuite> = if has_positive {
        Vec::new()
    } else {
        available.to_vec()
    };
    let mut banned: Vec<rustls::CipherSuite> = Vec::new();

    for token in tokens {
        if let Some(rest) = token.strip_prefix('!') {
            for suite in available {
                if cipher_matches(*suite, rest) {
                    if !banned.contains(&suite.suite()) {
                        banned.push(suite.suite());
                    }
                    selected.retain(|s| s.suite() != suite.suite());
                }
            }
        } else if let Some(rest) = token.strip_prefix('-') {
            selected.retain(|s| !cipher_matches(*s, rest));
        } else if let Some(rest) = token.strip_prefix('+') {
            let mut moved = Vec::new();
            selected.retain(|s| {
                if cipher_matches(*s, rest) {
                    moved.push(*s);
                    false
                } else {
                    true
                }
            });
            selected.extend(moved);
        } else {
            for suite in available {
                if !banned.contains(&suite.suite())
                    && cipher_matches(*suite, token)
                    && !selected.iter().any(|s| s.suite() == suite.suite())
                {
                    selected.push(*suite);
                }
            }
        }
    }

    if selected.is_empty() {
        return Err("no cipher match".to_string());
    }
    Ok(selected)
}

/// Returns whether a rustls cipher suite matches an OpenSSL/IANA cipher token.
fn cipher_matches(suite: SupportedCipherSuite, token: &str) -> bool {
    let upper = token.to_ascii_uppercase();
    let iana = format!("{:?}", suite.suite()).to_ascii_uppercase();
    let openssl = openssl_cipher_name(suite.suite());
    let is_tls13 = iana.starts_with("TLS13_");

    if upper == iana || upper == openssl {
        return true;
    }
    // Accept standard TLS 1.3 IANA name `TLS_AES_*` / `TLS_CHACHA20_*` for `TLS13_*`.
    if is_tls13
        && iana
            .strip_prefix("TLS13_")
            .is_some_and(|rest| format!("TLS_{rest}") == upper)
    {
        return true;
    }
    match upper.as_str() {
        "ALL" | "DEFAULT" | "HIGH" | "COMPLEMENTOFDEFAULT" => true,
        "TLSV1.3" | "TLS13" => is_tls13,
        "TLSV1.2" | "TLS12" => !is_tls13,
        "ECDHE" | "KECDHE" => !is_tls13 && iana.contains("ECDHE"),
        "RSA" | "ARSA" => iana.contains("_RSA_"),
        "ECDSA" | "AECDSA" => iana.contains("_ECDSA_"),
        "AES" | "AESGCM" => iana.contains("AES_") && iana.contains("GCM"),
        "AES128" => iana.contains("AES_128"),
        "AES256" => iana.contains("AES_256"),
        "CHACHA20" => iana.contains("CHACHA20"),
        "SHA256" => iana.ends_with("SHA256"),
        "SHA384" => iana.ends_with("SHA384"),
        _ => false,
    }
}

/// Maps rustls's `CipherSuite` variants to OpenSSL's cipher suite names.
fn openssl_cipher_name(suite: rustls::CipherSuite) -> &'static str {
    match suite {
        rustls::CipherSuite::TLS13_AES_256_GCM_SHA384 => "TLS_AES_256_GCM_SHA384",
        rustls::CipherSuite::TLS13_AES_128_GCM_SHA256 => "TLS_AES_128_GCM_SHA256",
        rustls::CipherSuite::TLS13_CHACHA20_POLY1305_SHA256 => "TLS_CHACHA20_POLY1305_SHA256",
        rustls::CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384 => {
            "ECDHE-ECDSA-AES256-GCM-SHA384"
        }
        rustls::CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256 => {
            "ECDHE-ECDSA-AES128-GCM-SHA256"
        }
        rustls::CipherSuite::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256 => {
            "ECDHE-ECDSA-CHACHA20-POLY1305"
        }
        rustls::CipherSuite::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384 => "ECDHE-RSA-AES256-GCM-SHA384",
        rustls::CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256 => "ECDHE-RSA-AES128-GCM-SHA256",
        rustls::CipherSuite::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256 => {
            "ECDHE-RSA-CHACHA20-POLY1305"
        }
        _ => "",
    }
}

/// The certificates of the PEM text `certificates`, and the first private key of `keys`.
fn client_identity(
    certificates: &str,
    keys: &str,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String> {
    let chain = CertificateDer::pem_slice_iter(certificates.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("Invalid TLS client cert PEM: {err}"))?;
    if chain.is_empty() {
        return Err("No valid certificates found in TLS cert option".to_string());
    }
    if keys.contains("ENCRYPTED") {
        return Err(
            "Encrypted TLS private keys (passphrase) are not supported; supply an unencrypted PEM key"
                .to_string(),
        );
    }
    match PrivateKeyDer::from_pem_slice(keys.as_bytes()) {
        Ok(key) => Ok((chain, key)),
        Err(pem::Error::NoItemsFound) => {
            Err("No valid private key found in TLS key option".to_string())
        }
        Err(err) => Err(format!("Invalid TLS client key PEM: {err}")),
    }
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
    /// The address checked in place of the host.
    address: Option<ServerName<'static>>,
}

impl NodeCertificateCheck {
    /// Why the check would refuse the certificates, if it would.
    fn refusal(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        host: &ServerName<'_>,
    ) -> Option<rustls::Error> {
        let host = self.address.as_ref().unwrap_or(host);
        self.web_pki
            .verify_server_cert(end_entity, intermediates, host, &[], UnixTime::now())
            .err()
    }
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
        let target_name = self.address.as_ref().unwrap_or(server_name);
        self.web_pki
            .verify_server_cert(end_entity, intermediates, target_name, ocsp_response, now)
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

/// Node's code for why it does not trust what a server presented
/// (`TLSSocket.authorizationError`, which is OpenSSL's code for the chain, or
/// `tls.checkServerIdentity`'s for the name): the OpenSSL refusals a pinned
/// request words ([`CertificateProblem`]), a few more OpenSSL names, and
/// rustls's own words for the rest.
fn authorization_error(
    error: &rustls::Error,
    end_entity: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
) -> String {
    if let Some(problem) = problem(error, end_entity, intermediates) {
        return problem.code().to_string();
    }
    let rustls::Error::InvalidCertificate(certificate) = error else {
        return error.to_string();
    };
    match certificate {
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            NameMismatch::CODE
        }
        CertificateError::BadSignature => "CERT_SIGNATURE_FAILURE",
        CertificateError::Revoked => "CERT_REVOKED",
        CertificateError::InvalidPurpose | CertificateError::InvalidPurposeContext { .. } => {
            "INVALID_PURPOSE"
        }
        _ => return error.to_string(),
    }
    .to_string()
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

pub(super) fn inside<'a>(
    _error: &'a (dyn StdError + 'static),
) -> Option<&'a (dyn StdError + 'static)> {
    None
}

pub(super) fn is_of_tls(error: &(dyn StdError + 'static)) -> bool {
    error.is::<rustls::Error>()
}

/// rustls makes the connection to a proxy as the one to a server.
pub(super) fn failure_of_a_proxy(_cause: &(dyn StdError + 'static)) -> Option<Failure> {
    None
}

/// What `cause` tells of a certificate. Of anything else it keeps rustls's words.
pub(super) fn failure(cause: &(dyn StdError + 'static)) -> Option<Failure> {
    let error = cause.downcast_ref::<rustls::Error>()?;
    let problem = match error {
        rustls::Error::InvalidCertificate(CertificateError::Other(OtherError(problem))) => {
            problem.downcast_ref::<CertificateProblem>().copied()
        }
        _ => None,
    };
    Some(
        problem
            .map(Failure::Certificate)
            .or_else(|| NameMismatch::of(error).map(Failure::Name))
            .unwrap_or_else(|| Failure::Other {
                code: None,
                words: error.to_string(),
            }),
    )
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
