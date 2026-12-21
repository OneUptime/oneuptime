//! How a pinned request checks the certificate an HTTPS server presents, and
//! the words Node (OpenSSL) gives a certificate it refuses.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, Der, PrivateKeyDer, ServerName, TrustAnchor, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, OtherError, RootCertStore,
    SignatureScheme, SupportedCipherSuite, SupportedProtocolVersion,
};
use std::fmt::Display;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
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

/// Whether `pem` holds a certificate a client can trust, in PEM: text of a certificate's shape
/// that does not parse as one is none.
pub fn is_certificate_pem(pem: &str) -> bool {
    CertificateDer::from_pem_slice(pem.as_bytes())
        .is_ok_and(|certificate| RootCertStore::empty().add(certificate).is_ok())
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

    /// Returns a new [`TrustRoots`] trusting all roots in `self` plus `extra`.
    pub fn with_extra(&self, extra: impl IntoIterator<Item = CertificateDer<'static>>) -> Self {
        let mut roots = (*self.0).clone();
        roots.add_parsable_certificates(extra);
        Self(Arc::new(roots))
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

/// Per-request TLS options matching Node's `https.Agent` TLS configuration.
///
/// Its `Debug` says which certificates and keys it holds - how many, or whether there is one -
/// and never what they are: a client's private key, a PKCS#12 bundle and a passphrase stay out
/// of every log that formats it, and so out of a [`crate::client::PinnedRequest`]'s.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TlsOptions {
    /// Custom root CA certificate PEM bundle(s) (`ca`). When `Some`, replaces
    /// the default root store (an empty or unparsable bundle trusts nothing).
    pub ca_pems: Option<Vec<String>>,
    /// Client certificate chain PEM(s) (`cert`) for mutual TLS.
    pub cert_pems: Vec<String>,
    /// Client private key PEM(s) (`key`) for mutual TLS.
    pub key_pems: Vec<String>,
    /// Optional PKCS#12 (`pfx`) bundle bytes.
    pub pfx: Option<Vec<u8>>,
    /// Optional passphrase for an encrypted private key or `pfx`.
    pub passphrase: Option<String>,
    /// OpenSSL or IANA cipher suite filter string (`ciphers`).
    pub ciphers: Option<String>,
    /// Minimum TLS protocol version (`minVersion`, e.g. `"TLSv1.2"`, `"TLSv1.3"`).
    pub min_version: Option<String>,
    /// Maximum TLS protocol version (`maxVersion`, e.g. `"TLSv1.2"`, `"TLSv1.3"`).
    pub max_version: Option<String>,
    /// Legacy OpenSSL protocol method (`secureProtocol`, e.g. `"TLSv1_2_method"`).
    pub secure_protocol: Option<String>,
    /// OpenSSL `honorCipherOrder` flag.
    pub honor_cipher_order: Option<bool>,
    /// Custom ALPN protocols (`ALPNProtocols`). When empty, defaults to `["http/1.1"]`.
    pub alpn_protocols: Vec<Vec<u8>>,
    /// Custom SNI server name (`servername`). `Some("")` disables SNI;
    /// `Some(name)` overrides the TLS server name and certificate identity check
    /// while keeping SSRF validation and pinned IP dialing on the original URL.
    pub servername: Option<String>,
}

impl std::fmt::Debug for TlsOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let alpn: Vec<String> = self
            .alpn_protocols
            .iter()
            .map(|protocol| String::from_utf8_lossy(protocol).into_owned())
            .collect();
        f.debug_struct("TlsOptions")
            .field("ca_pems", &self.ca_pems.as_ref().map(Vec::len))
            .field("cert_pems", &self.cert_pems.len())
            .field("key_pems", &self.key_pems.len())
            .field("pfx", &self.pfx.is_some())
            .field("passphrase", &self.passphrase.is_some())
            .field("ciphers", &self.ciphers)
            .field("min_version", &self.min_version)
            .field("max_version", &self.max_version)
            .field("secure_protocol", &self.secure_protocol)
            .field("honor_cipher_order", &self.honor_cipher_order)
            .field("alpn_protocols", &alpn)
            .field("servername", &self.servername)
            .finish()
    }
}

/// The TLS config of a client of its own that trusts `roots` and applies
/// per-request [`TlsOptions`], checking an HTTPS server's certificate as
/// [`node_tls_config`] does.
pub fn node_tls_config_with_options(
    check: CertificateCheck,
    roots: &TrustRoots,
    options: &TlsOptions,
) -> Result<ClientConfig, String> {
    client_config_with_options(check, roots.store(), options)
}

/// The TLS config of one pinned request: reqwest's own (every TLS version
/// rustls has, ALPN `http/1.1`) on aws-lc-rs, the workspace's crypto provider,
/// checking certificates against `roots` as `check` says.
pub(crate) fn client_config(
    check: CertificateCheck,
    roots: Arc<RootCertStore>,
) -> Result<ClientConfig, String> {
    client_config_with_options(check, roots, &TlsOptions::default())
}

/// Builds a rustls [`ClientConfig`] honoring per-request [`TlsOptions`] on top
/// of `default_roots` and `check`.
pub(crate) fn client_config_with_options(
    check: CertificateCheck,
    default_roots: Arc<RootCertStore>,
    options: &TlsOptions,
) -> Result<ClientConfig, String> {
    let roots = match &options.ca_pems {
        Some(pems) => {
            let mut custom = RootCertStore::empty();
            for pem in pems {
                custom.add_parsable_certificates(
                    CertificateDer::pem_slice_iter(pem.as_bytes()).map_while(Result::ok),
                );
            }
            if custom.is_empty() {
                custom.roots.push(NO_ANCHOR);
            }
            Arc::new(custom)
        }
        None => default_roots,
    };

    let mut versions = select_protocol_versions(
        options.min_version.as_deref(),
        options.max_version.as_deref(),
        options.secure_protocol.as_deref(),
    )?;

    let mut raw_provider = rustls::crypto::aws_lc_rs::default_provider();
    if let Some(ref cipher_spec) = options.ciphers {
        raw_provider.cipher_suites =
            filter_cipher_suites(&raw_provider.cipher_suites, cipher_spec)?;
        versions.retain(|ver| {
            raw_provider
                .cipher_suites
                .iter()
                .any(|cs| cs.version() == *ver)
        });
        if versions.is_empty() {
            return Err("no cipher match".to_string());
        }
    }
    let provider = Arc::new(raw_provider);

    let web_pki = WebPkiServerVerifier::builder_with_provider(roots, Arc::clone(&provider))
        .build()
        .map_err(setup_error)?;

    // If `servername` is an IP literal, RFC 6066 forbids IP addresses in TLS SNI,
    // so we disable SNI and check the certificate identity against that IP
    // directly inside our verifier without altering the TCP target.
    let verify_server_name_override = match options.servername.as_deref() {
        Some(name) if !name.is_empty() => match name.parse::<IpAddr>() {
            Ok(ip) => Some(ServerName::IpAddress(ip.into())),
            Err(_) => {
                // Validate non-IP servername up front so bad hostnames fail cleanly.
                let _ = ServerName::try_from(name.to_string())
                    .map_err(|err| format!("Invalid TLS servername '{name}': {err}"))?;
                None
            }
        },
        _ => None,
    };

    let verifier = Arc::new(NodeCertificateCheck {
        web_pki,
        check,
        server_name_override: verify_server_name_override.clone(),
    });

    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&versions)
        .map_err(setup_error)?
        .dangerous()
        .with_custom_certificate_verifier(verifier);

    let mut config = match load_client_identity(options)? {
        Some((cert_chain, private_key)) => builder
            .with_client_auth_cert(cert_chain, private_key)
            .map_err(setup_error)?,
        None => builder.with_no_client_auth(),
    };

    if options.alpn_protocols.is_empty() {
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
    } else {
        config.alpn_protocols = options.alpn_protocols.clone();
    }

    if options.servername.as_deref() == Some("") || verify_server_name_override.is_some() {
        config.enable_sni = false;
    }

    Ok(config)
}

/// Resolves `minVersion`, `maxVersion`, and `secureProtocol` into the matching
/// rustls protocol versions.
fn select_protocol_versions(
    min_version: Option<&str>,
    max_version: Option<&str>,
    secure_protocol: Option<&str>,
) -> Result<Vec<&'static SupportedProtocolVersion>, String> {
    if let Some(proto) = secure_protocol {
        if min_version.is_some() || max_version.is_some() {
            return Err(
                "Cannot set secureProtocol together with minVersion or maxVersion".to_string(),
            );
        }
        return match proto {
            "TLS_method" | "TLS_client_method" | "SSLv23_method" | "SSLv23_client_method" => {
                Ok(rustls::ALL_VERSIONS.to_vec())
            }
            "TLSv1_3_method" | "TLSv1_3_client_method" => Ok(vec![&rustls::version::TLS13]),
            "TLSv1_2_method" | "TLSv1_2_client_method" => Ok(vec![&rustls::version::TLS12]),
            "TLSv1_1_method"
            | "TLSv1_1_client_method"
            | "TLSv1_method"
            | "TLSv1_client_method"
            | "SSLv3_method"
            | "SSLv3_client_method" => Err(format!(
                "Unsupported TLS protocol '{proto}': only TLSv1.2 and TLSv1.3 are supported"
            )),
            other => Err(format!("Unknown secureProtocol '{other}'")),
        };
    }

    if min_version.is_none() && max_version.is_none() {
        return Ok(rustls::ALL_VERSIONS.to_vec());
    }

    let parse_rank = |v: &str| -> Result<u8, String> {
        match v {
            "SSLv3" => Ok(0),
            "TLSv1" => Ok(1),
            "TLSv1.1" => Ok(2),
            "TLSv1.2" => Ok(3),
            "TLSv1.3" => Ok(4),
            other => Err(format!("Invalid TLS version '{other}'")),
        }
    };

    let min_rank = match min_version {
        Some(v) => parse_rank(v)?,
        None => 3,
    };
    let max_rank = match max_version {
        Some(v) => parse_rank(v)?,
        None => 4,
    };
    if min_rank > max_rank {
        return Err("minVersion cannot be greater than maxVersion".to_string());
    }

    let mut versions = Vec::new();
    if (min_rank..=max_rank).contains(&4) {
        versions.push(&rustls::version::TLS13);
    }
    if (min_rank..=max_rank).contains(&3) {
        versions.push(&rustls::version::TLS12);
    }
    if versions.is_empty() {
        return Err(
            "No supported TLS protocol versions match minVersion/maxVersion (only TLSv1.2 and TLSv1.3 are supported)"
                .to_string(),
        );
    }
    Ok(versions)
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

/// Loads optional mTLS client certificate chain and private key from [`TlsOptions`].
fn load_client_identity(
    options: &TlsOptions,
) -> Result<Option<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)>, String> {
    if options.pfx.is_some() {
        return Err(
            "PKCS#12 (pfx) client bundles are not supported; supply PEM cert and key instead"
                .to_string(),
        );
    }
    if options.cert_pems.is_empty() && options.key_pems.is_empty() {
        return Ok(None);
    }
    if options.cert_pems.is_empty() || options.key_pems.is_empty() {
        return Err("TLS client certificate requires both cert and key".to_string());
    }

    let mut cert_chain = Vec::new();
    for pem in &options.cert_pems {
        for item in CertificateDer::pem_slice_iter(pem.as_bytes()) {
            let cert = item.map_err(|err| format!("Invalid TLS client cert PEM: {err}"))?;
            cert_chain.push(cert);
        }
    }
    if cert_chain.is_empty() {
        return Err("No valid certificates found in TLS cert option".to_string());
    }

    for key_pem in &options.key_pems {
        if key_pem.contains("BEGIN ENCRYPTED PRIVATE KEY") || key_pem.contains("ENCRYPTED") {
            return Err(
                "Encrypted TLS private keys (passphrase) are not supported; supply an unencrypted PEM key"
                    .to_string(),
            );
        }
        match PrivateKeyDer::from_pem_slice(key_pem.as_bytes()) {
            Ok(key) => return Ok(Some((cert_chain, key))),
            Err(pem::Error::NoItemsFound) => continue,
            Err(err) => return Err(format!("Invalid TLS client key PEM: {err}")),
        }
    }

    Err("No valid private key found in TLS key option".to_string())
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
    server_name_override: Option<ServerName<'static>>,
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
        let target_name = self.server_name_override.as_ref().unwrap_or(server_name);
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

/// What a server presented to a client that takes any certificate, as Node's
/// `tls.connect` with `rejectUnauthorized: false` takes it, and whether Node
/// would have trusted it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PresentedCertificate {
    /// The certificates it presented, its own first.
    pub chain: Vec<CertificateDer<'static>>,
    /// Why Node would not have trusted it (`TLSSocket.authorizationError`):
    /// OpenSSL's code for a chain it refuses (`DEPTH_ZERO_SELF_SIGNED_CERT`,
    /// `CERT_HAS_EXPIRED`, ...), or `ERR_TLS_CERT_ALTNAME_INVALID` for a
    /// chain it trusts that does not name the host; `None` when it would.
    pub authorization_error: Option<String>,
}

/// Where a client made with [`node_tls_config_reading`] keeps what the
/// server presented, once its handshake has checked it.
#[derive(Debug, Clone, Default)]
pub struct PresentedCertificates(Arc<Mutex<Option<PresentedCertificate>>>);

impl PresentedCertificates {
    /// What the server presented: `None` until a handshake got that far.
    pub fn take(&self) -> Option<PresentedCertificate> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    fn keep(&self, presented: PresentedCertificate) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(presented);
    }
}

/// The TLS config of a client that reads whatever certificate a server
/// presents, as Node's `tls.connect` does with `rejectUnauthorized: false`
/// and no ALPN: the handshake goes on whatever the chain is (the server must
/// still prove it holds the certificate's key), and what it presented is
/// kept in the slot it comes with, with what Node would have refused it for
/// against `roots` (see [`PresentedCertificate::authorization_error`]).
pub fn node_tls_config_reading(
    roots: &TrustRoots,
) -> Result<(ClientConfig, PresentedCertificates), String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let web_pki = WebPkiServerVerifier::builder_with_provider(roots.store(), Arc::clone(&provider))
        .build()
        .map_err(setup_error)?;
    let presented = PresentedCertificates::default();
    let verifier = Arc::new(ReadingCertificateCheck {
        web_pki,
        presented: presented.clone(),
    });
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(rustls::ALL_VERSIONS)
        .map_err(setup_error)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok((config, presented))
}

/// reqwest's web PKI check, made only to say what Node would have said of
/// the chain: the chain is taken, and kept, whatever it says.
#[derive(Debug)]
struct ReadingCertificateCheck {
    web_pki: Arc<WebPkiServerVerifier>,
    presented: PresentedCertificates,
}

impl ServerCertVerifier for ReadingCertificateCheck {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let authorization_error = self
            .web_pki
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
            .err()
            .map(|error| authorization_error(&error, end_entity, intermediates));
        let chain = std::iter::once(end_entity)
            .chain(intermediates)
            .map(|certificate| certificate.clone().into_owned())
            .collect();
        self.presented.keep(PresentedCertificate {
            chain,
            authorization_error,
        });
        Ok(ServerCertVerified::assertion())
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

    #[test]
    fn tls_options_validate_versions_ciphers_and_client_identity() {
        let roots = TrustRoots::web_pki();
        // Version bounds & secureProtocol
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                min_version: Some("TLSv1.3".to_string()),
                max_version: Some("TLSv1.3".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_ok());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                min_version: Some("TLSv1.3".to_string()),
                max_version: Some("TLSv1.2".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_err());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                secure_protocol: Some("TLSv1_2_method".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_ok());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                min_version: Some("TLSv1.2".to_string()),
                secure_protocol: Some("TLSv1_2_method".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_err());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                secure_protocol: Some("TLSv1_method".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_err());

        // Ciphers (TLS 1.3-only, TLS 1.2-only, exclusion, empty match)
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                ciphers: Some("TLS_AES_256_GCM_SHA384".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_ok());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                ciphers: Some("ECDHE-RSA-AES128-GCM-SHA256".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_ok());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                ciphers: Some("TLS_AES_256_GCM_SHA384".to_string()),
                max_version: Some("TLSv1.2".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_err());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                ciphers: Some("NOT_A_REAL_CIPHER".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_err());

        // Missing key, encrypted key, and pfx errors
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                cert_pems: vec!["dummy".to_string()],
                ..TlsOptions::default()
            }
        )
        .is_err());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                pfx: Some(vec![0x30, 0x82]),
                ..TlsOptions::default()
            }
        )
        .is_err());

        // ALPN and empty servername disable SNI
        let cfg = node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                alpn_protocols: vec![b"custom/1".to_vec(), b"http/1.1".to_vec()],
                servername: Some(String::new()),
                ..TlsOptions::default()
            },
        );
        assert!(cfg.is_ok(), "{cfg:?}");
        if let Ok(cfg) = cfg {
            assert_eq!(
                cfg.alpn_protocols,
                vec![b"custom/1".to_vec(), b"http/1.1".to_vec()]
            );
            assert!(!cfg.enable_sni);
        }
    }

    /// Formatting the options, alone or in a pinned request, names how many certificates and keys
    /// they hold and never what any of them is (#15126).
    #[test]
    fn debug_never_prints_a_key_a_bundle_or_a_passphrase() {
        let key = "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC\n-----END PRIVATE KEY-----";
        let certificate =
            "-----BEGIN CERTIFICATE-----\nMIIDazCCAlOgAwIBAgIUCERTCERT\n-----END CERTIFICATE-----";
        let options = TlsOptions {
            ca_pems: Some(vec![certificate.to_string(), certificate.to_string()]),
            cert_pems: vec![certificate.to_string()],
            key_pems: vec![key.to_string()],
            pfx: Some(b"PFXBUNDLEBYTES".to_vec()),
            passphrase: Some("correct-horse-battery".to_string()),
            ciphers: Some("TLS_AES_128_GCM_SHA256".to_string()),
            min_version: Some("TLSv1.2".to_string()),
            alpn_protocols: vec![b"h2".to_vec()],
            servername: Some("api.example.com".to_string()),
            ..TlsOptions::default()
        };
        let request = crate::client::PinnedRequest {
            method: http::Method::GET,
            url: "https://api.example.com/",
            resolved_ips: Vec::new(),
            headers: http::HeaderMap::new(),
            body: None,
            certificate_check: CertificateCheck::default(),
            tls_options: options.clone(),
        };
        let compact = [format!("{options:?}"), format!("{request:?}")];
        let pretty = format!("{options:#?}");
        for printed in compact.iter().chain([&pretty]) {
            for secret in [
                "PRIVATE KEY",
                "MIIEvQIBADANBgkqhkiG9w0BAQEFAASC",
                "MIIDazCCAlOgAwIBAgIUCERTCERT",
                "PFXBUNDLEBYTES",
                "80, 70, 88",
                "correct-horse-battery",
            ] {
                assert!(!printed.contains(secret), "{secret} in {printed}");
            }
        }
        for printed in &compact {
            for said in [
                "ca_pems: Some(2)",
                "cert_pems: 1",
                "key_pems: 1",
                "pfx: true",
                "passphrase: true",
                "ciphers: Some(\"TLS_AES_128_GCM_SHA256\")",
                "min_version: Some(\"TLSv1.2\")",
                "alpn_protocols: [\"h2\"]",
                "servername: Some(\"api.example.com\")",
            ] {
                assert!(printed.contains(said), "{said} not in {printed}");
            }
        }
        let none = format!("{:?}", TlsOptions::default());
        assert!(
            none.contains("ca_pems: None") && none.contains("pfx: false"),
            "{none}"
        );
    }

    #[test]
    fn tls_options_ca_pems_ciphers_protocols_servername_and_mtls_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let key = rcgen::KeyPair::generate()?;
        let cert =
            rcgen::CertificateParams::new(vec!["client.test".to_string()])?.self_signed(&key)?;
        let cert_pem = cert.pem();
        let key_pem = key.serialize_pem();

        assert!(is_certificate_pem(&cert_pem));
        assert!(!is_certificate_pem("not a pem"));
        assert!(!is_certificate_pem(&key_pem));

        let roots = TrustRoots::web_pki().with_extra([cert.der().clone()]);

        // Custom ca_pems (valid PEM + empty fallback to NO_ANCHOR).
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                ca_pems: Some(vec![cert_pem.clone()]),
                ..TlsOptions::default()
            }
        )
        .is_ok());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                ca_pems: Some(vec!["not-a-cert".to_string()]),
                ..TlsOptions::default()
            }
        )
        .is_ok());

        // IP servername disables SNI; invalid non-IP servername returns error.
        let ip_cfg = node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                servername: Some("127.0.0.1".to_string()),
                ..TlsOptions::default()
            },
        )?;
        assert!(!ip_cfg.enable_sni);
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                servername: Some("bad host name!".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_err());

        // Protocol selection branches (secure_protocol + min/max version ranks & errors).
        for proto in ["TLS_method", "TLSv1_3_method", "TLSv1_2_method"] {
            assert!(node_tls_config_with_options(
                CertificateCheck::Required,
                &roots,
                &TlsOptions {
                    secure_protocol: Some(proto.to_string()),
                    ..TlsOptions::default()
                }
            )
            .is_ok());
        }
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                secure_protocol: Some("BOGUS_method".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_err());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                min_version: Some("SSLv3".to_string()),
                max_version: Some("TLSv1.3".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_ok());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                min_version: Some("TLSv1".to_string()),
                max_version: Some("TLSv1.1".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_err());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                min_version: Some("TLSv9".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_err());

        // Cipher list modifiers (!, -, +, OpenSSL groups, and empty spec).
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                ciphers: Some("  : , ".to_string()),
                ..TlsOptions::default()
            }
        )
        .is_err());
        for spec in [
            "!AES128:-CHACHA20:+SHA384",
            "ALL:TLS13:TLS12:ECDHE:RSA:ECDSA:AES:AES256:SHA256",
        ] {
            assert!(
                node_tls_config_with_options(
                    CertificateCheck::Required,
                    &roots,
                    &TlsOptions {
                        ciphers: Some(spec.to_string()),
                        ..TlsOptions::default()
                    }
                )
                .is_ok(),
                "{spec}"
            );
        }

        // mTLS client identity: valid cert+key, empty cert, encrypted key, missing key.
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                cert_pems: vec![cert_pem.clone()],
                key_pems: vec![key_pem],
                ..TlsOptions::default()
            }
        )
        .is_ok());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                cert_pems: vec!["not a cert".to_string()],
                key_pems: vec!["not a key".to_string()],
                ..TlsOptions::default()
            }
        )
        .is_err());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                cert_pems: vec![cert_pem.clone()],
                key_pems: vec!["-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAA\n-----END ENCRYPTED PRIVATE KEY-----".to_string()],
                ..TlsOptions::default()
            }
        )
        .is_err());
        assert!(node_tls_config_with_options(
            CertificateCheck::Required,
            &roots,
            &TlsOptions {
                cert_pems: vec![cert_pem],
                key_pems: vec!["no pem items here".to_string()],
                ..TlsOptions::default()
            }
        )
        .is_err());
        Ok(())
    }
}
