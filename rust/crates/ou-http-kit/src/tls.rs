//! The TLS of a client's own connections: what it trusts, how it checks the certificate an
//! HTTPS server presents, and the words Node (OpenSSL) gives a certificate it refuses.
//!
//! The server and the probe make their connections with OpenSSL (feature `openssl`, through
//! `ou-tls`), at the level Node had. The agent and the CLI are built for other systems too, and
//! make them with rustls (through its twin `ou-rustls`), which takes the same certificates.

#[cfg(feature = "openssl")]
mod on_openssl;
#[cfg(not(feature = "openssl"))]
mod on_rustls;

#[cfg(feature = "openssl")]
use on_openssl as reqwests;
#[cfg(not(feature = "openssl"))]
use on_rustls as reqwests;
#[cfg(not(feature = "openssl"))]
use ou_rustls as library;
#[cfg(feature = "openssl")]
use ou_tls as library;

use crate::connect::going_through_addresses;
use library::{ChainProblem, Check, Identity, Options, Roots};
use rustls::client::verify_server_name;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::server::ParsedCertificate;
use std::error::Error as StdError;
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::task::{Context, Poll};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::proxy::through_the_outbound_proxy;

pub use library::{NameMismatch, TlsError};

/// Whether a client checks the certificate a server presents. A client that nothing was said to
/// about it has [`CertificateCheck::of_process`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateCheck {
    /// It must chain to a certificate the client trusts and name the host,
    /// whatever this installation says of its other clients (`rejectUnauthorized: true`).
    Required,
    /// Any certificate is taken, as Node takes one with `rejectUnauthorized:
    /// false`; the server must still prove it holds the certificate's key.
    /// It is the one request's: the SSRF checks and the pinned addresses
    /// apply all the same.
    Skipped,
}

/// A certificate a client refused, as Node words the refusal: the text of the
/// OpenSSL error it reports, which is the last one its check of the chain
/// found.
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
    /// Anything else OpenSSL finds: a key too short, an authority that may
    /// not sign, a certificate made for something else.
    #[error("{words}")]
    Other {
        /// Node's code for it.
        code: &'static str,
        /// OpenSSL's words.
        words: &'static str,
    },
}

impl CertificateCheck {
    /// As this installation has it: [`CertificateCheck::Required`], or with
    /// `NODE_TLS_REJECT_UNAUTHORIZED=0` (the chart's `ssl.skipVerification`) `Skipped`, as each
    /// client of Node's that named no `rejectUnauthorized` (#17957). The setting is read once.
    pub fn of_process() -> Self {
        match Check::of_process() {
            Check::Skipped => Self::Skipped,
            Check::Required | Check::ChainOnly => Self::Required,
        }
    }
}

/// Logs, as a warning, that this program checks no server's certificate, if that is so. For the
/// start of a program, once its logs are set up.
pub fn warn_if_nothing_is_checked() {
    if CertificateCheck::of_process() == CertificateCheck::Skipped {
        tracing::warn!("{CHECKS_NOTHING}");
    }
}

/// What a program says at its start with `NODE_TLS_REJECT_UNAUTHORIZED=0`.
pub const CHECKS_NOTHING: &str = "NODE_TLS_REJECT_UNAUTHORIZED=0: this program takes any \
    certificate from the servers it connects to, so whoever is on the way can read and change \
    what it sends. Remove the setting (Helm: ssl.skipVerification) and have OneUptime trust \
    your own certificate authority instead: TRUSTED_CA_CERTIFICATES_FILE on Docker Compose, \
    ssl.trustedCaBundle on Kubernetes, NODE_EXTRA_CA_CERTS elsewhere";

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
            Self::Other { code, .. } => code,
        }
    }
}

/// Why a TLS connection was not made, as an error's cause tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Failure {
    Certificate(CertificateProblem),
    Name(NameMismatch),
    /// Another reason, with Node's code for it if there is one.
    Other {
        code: Option<String>,
        words: String,
    },
}

impl Failure {
    /// What `cause` tells, if it is an error of the TLS library.
    pub(crate) fn of(cause: &(dyn StdError + 'static)) -> Option<Self> {
        reason(cause).map(Self::from)
    }

    /// The same of an outbound proxy that is reached over TLS, of which [`Failure::of`] tells
    /// nothing: its certificate is not the one of a request's server.
    pub(crate) fn of_a_proxy(cause: &(dyn StdError + 'static)) -> Option<Self> {
        reqwests::reason_of_a_proxy(cause).map(Self::from)
    }

    pub(crate) fn code(&self) -> Option<String> {
        match self {
            Self::Certificate(problem) => Some(problem.code().to_string()),
            Self::Name(_) => Some(NameMismatch::CODE.to_string()),
            Self::Other { code, .. } => code.clone(),
        }
    }
}

impl From<TlsError> for Failure {
    fn from(error: TlsError) -> Self {
        match error {
            TlsError::Certificate(found) => Self::Certificate(found.into()),
            TlsError::Name(mismatch) => Self::Name(mismatch),
            other => Self::Other {
                code: other.code(),
                words: other.to_string(),
            },
        }
    }
}

impl From<ChainProblem> for CertificateProblem {
    fn from(found: ChainProblem) -> Self {
        [
            Self::SelfSigned,
            Self::FirstUnverified,
            Self::SelfSignedInChain,
            Self::IssuerUnknown,
            Self::Expired,
            Self::NotYetValid,
        ]
        .into_iter()
        .find(|known| known.code() == found.code())
        .unwrap_or(Self::Other {
            code: found.code(),
            words: found.words(),
        })
    }
}

/// Whether the URL of an HTTP request is the one place that says the server's name for the
/// handshake, so that [`TlsOptions::servername`] has to go there.
pub(crate) const IS_NAMED_BY_THE_URL: bool = reqwests::IS_NAMED_BY_THE_URL;

/// The error inside `error`, where `native-tls` holds one that its `source` does not name.
pub(crate) fn inside<'a>(
    error: &'a (dyn StdError + 'static),
) -> Option<&'a (dyn StdError + 'static)> {
    let error: &io::Error = error.downcast_ref::<native_tls::Error>()?.get_ref();
    Some(error)
}

/// Whether `error` is one of a TLS connection, whatever ended it.
pub(crate) fn is_of_tls(error: &(dyn StdError + 'static)) -> bool {
    error.is::<native_tls::Error>() || reqwests::is_of_tls(error)
}

/// What `cause` tells, if it is an error of the TLS library.
pub(crate) fn reason(cause: &(dyn StdError + 'static)) -> Option<TlsError> {
    reqwests::reason(cause)
}

/// What a client makes its TLS connections with.
#[derive(Debug, Clone)]
pub struct ClientTls(library::Connector);

impl ClientTls {
    /// `builder`, whose client makes its TLS connections with this. The one to an outbound proxy
    /// the environment names is made as every other request's: this is about servers (#17556).
    /// Which addresses the client connects to is said afterwards ([`crate::pinned_client`]).
    pub fn onto(&self, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        reqwests::onto(&self.0, going_through_addresses(builder))
    }

    /// The same, for a library that takes the TLS library's own.
    pub fn connector(&self) -> reqwests::Connector {
        reqwests::connector(&self.0)
    }

    /// The same, offering `protocols` (ALPN) in place of `http/1.1`: with none, nothing is
    /// offered.
    pub fn offering(&self, protocols: &[&[u8]]) -> Result<Self, String> {
        let protocols = protocols.iter().map(|protocol| protocol.to_vec()).collect();
        self.0.offering(protocols).map(Self).map_err(words)
    }

    /// Makes `stream`, a connection to `host` (a DNS name or an address), one of TLS. The
    /// caller sets the time limit.
    pub async fn connect<S>(&self, host: &str, stream: S) -> io::Result<TlsStream<S>>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        self.0.connect(host, stream).await.map(TlsStream)
    }
}

/// A TLS connection a [`ClientTls`] made.
#[derive(Debug)]
pub struct TlsStream<S>(library::TlsStream<S>);

impl<S> TlsStream<S> {
    /// What the server presented, and what Node would have refused it for.
    pub fn presented(&self) -> PresentedCertificate {
        let certificates = self.0.session().certificates();
        let problem = self.0.problem();
        PresentedCertificate {
            chain: certificates.into_iter().map(CertificateDer::from).collect(),
            authorization_error: problem
                .map(|problem| problem.code().unwrap_or_else(|| problem.to_string())),
        }
    }

    /// The protocol the server chose of those offered (ALPN).
    pub fn alpn(&self) -> Option<&[u8]> {
        self.0.session().alpn()
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for TlsStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for TlsStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

/// What a server presented, and whether Node would have trusted it.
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

impl PresentedCertificate {
    /// Whether the server's certificate lists `host` in its subjectAltName. A name in its Common
    /// Name is none it lists.
    pub fn lists(&self, host: &str) -> bool {
        let (Some(own), Ok(host)) = (self.chain.first(), ServerName::try_from(host)) else {
            return false;
        };
        let own = ParsedCertificate::try_from(own);
        own.is_ok_and(|own| verify_server_name(&own, &host).is_ok())
    }
}

/// The TLS of a client of its own that checks a server's certificate as a
/// pinned request does: against this process's roots (see
/// [`TrustRoots::of_process`]), as `check` says, a refusal being one
/// [`crate::certificate_problem`] finds.
pub fn node_tls_config(check: CertificateCheck) -> Result<ClientTls, String> {
    node_tls_config_with(check, &TrustRoots::of_process())
}

/// The TLS of a client of its own that trusts only the certificates `ca`
/// (PEM) holds, as Node's `ca` option does (see [`TrustRoots::of_pem`]).
pub fn node_tls_config_trusting(check: CertificateCheck, ca: &str) -> Result<ClientTls, String> {
    node_tls_config_with(check, &TrustRoots::of_pem(ca.as_bytes()))
}

/// The TLS of a client of its own that trusts `roots`, checking a server's
/// certificate as [`node_tls_config`] does.
pub fn node_tls_config_with(
    check: CertificateCheck,
    roots: &TrustRoots,
) -> Result<ClientTls, String> {
    node_tls_config_with_options(check, roots, &TlsOptions::default())
}

/// The TLS of a client of its own that trusts `roots` and applies
/// [`TlsOptions`], checking a server's certificate as [`node_tls_config`]
/// does.
pub fn node_tls_config_with_options(
    check: CertificateCheck,
    roots: &TrustRoots,
    options: &TlsOptions,
) -> Result<ClientTls, String> {
    let only = options.ca_pems.as_ref().map(|pems| {
        let read: Vec<Vec<u8>> = (pems.iter())
            .flat_map(|pem| Roots::of_pem(pem.as_bytes()).der())
            .collect();
        Roots::of_der(read.iter().map(Vec::as_slice))
    });
    let made = Options {
        check: match check {
            CertificateCheck::Required => Check::Required,
            CertificateCheck::Skipped => Check::Skipped,
        },
        identity: options.identity()?,
        ciphers: options.ciphers.clone(),
        alpn: options.offered(),
        server_name: options.servername.clone(),
        ..options.with_the_versions()?
    };
    library::Connector::new(only.as_ref().unwrap_or(&roots.0), made)
        .map(ClientTls)
        .map_err(words)
}

fn words(error: TlsError) -> String {
    error.to_string()
}

/// Whether `pem` holds a certificate a client can trust, in PEM: text of a certificate's shape
/// that does not parse as one is none.
pub fn is_certificate_pem(pem: &str) -> bool {
    !TrustRoots::of_pem(pem.as_bytes()).is_empty()
}

/// The certificates a client trusts (see [`node_tls_config_with`] and
/// [`crate::PinnedRequest::send_direct_trusting`]).
#[derive(Debug, Clone)]
pub struct TrustRoots(Roots);

impl TrustRoots {
    /// The web PKI's roots.
    pub fn web_pki() -> Self {
        Self(Roots::public())
    }

    /// The certificates `pem` holds, and nothing else, as Node's `ca` option
    /// is trusted: read up to the first that cannot be, as OpenSSL reads
    /// them. Without any, nothing is trusted.
    pub fn of_pem(pem: &[u8]) -> Self {
        Self(Roots::of_pem(pem))
    }

    /// What Node trusts when started with `--use-openssl-ca`, as Node's
    /// Runner is: the certificates of OpenSSL's store (the file
    /// `SSL_CERT_FILE` names and the directories `SSL_CERT_DIR` name, else
    /// the system's own) and, as `NODE_EXTRA_CA_CERTS` adds them, those of
    /// the PEM file `extra`, read up to the first that cannot be. A store
    /// that holds none trusts nothing, as Node's does. With them, the
    /// warning Node prints when `extra` could not be read through.
    pub fn openssl_store(extra: Option<&Path>) -> (Self, Option<String>) {
        let store = rustls_native_certs::load_native_certs().certs;
        Self(Roots::of_der(store.iter().map(AsRef::as_ref))).and_file(extra)
    }

    /// What Node trusts when started without `--use-openssl-ca`, as
    /// OneUptime's app image starts it: the roots it was built with, the web
    /// PKI's, and, as `NODE_EXTRA_CA_CERTS` adds them, the certificates of
    /// the PEM file `extra`, read up to the first that cannot be. With them,
    /// the warning Node prints when `extra` could not be read through.
    pub fn web_pki_and(extra: Option<&Path>) -> (Self, Option<String>) {
        Self::web_pki().and_file(extra)
    }

    /// This process's: [`TrustRoots::web_pki_and`] the file
    /// `NODE_EXTRA_CA_CERTS` names. The file is read once, the first time a
    /// client asks, as Node reads it once, as it starts; its warning, if it
    /// could not be read through, is logged then.
    pub fn of_process() -> Self {
        Self(Roots::of_process())
    }

    /// Has [`TrustRoots::of_process`] hold what this machine trusts as well: what
    /// [`TrustRoots::openssl_store`] is made of. For the start of a program, as nothing changes
    /// once a client has asked for them. What is wrong with the file `NODE_EXTRA_CA_CERTS` names
    /// is returned, for the program to say.
    pub fn trust_the_systems() -> Option<String> {
        Roots::trust_the_systems()
    }

    /// Returns a new [`TrustRoots`] trusting all roots in `self` plus `extra`.
    pub fn with_extra(&self, extra: impl IntoIterator<Item = CertificateDer<'static>>) -> Self {
        let extra: Vec<CertificateDer<'static>> = extra.into_iter().collect();
        Self(self.0.with_der(extra.iter().map(AsRef::as_ref)))
    }

    /// These and the certificates of the PEM file at `path`, read up to the first that cannot be,
    /// with the warning Node prints when they could not all be read.
    pub fn with_file(&self, path: &Path) -> (Self, Option<String>) {
        let (roots, warning) = self.0.with_file(path);
        (Self(roots), warning)
    }

    /// How many certificates are trusted.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether nothing is trusted.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn and_file(self, extra: Option<&Path>) -> (Self, Option<String>) {
        match extra {
            Some(path) => self.with_file(path),
            None => (self, None),
        }
    }
}

/// `builder`, trusting this process's roots (see [`TrustRoots::of_process`]) and checking as
/// this installation says (see [`CertificateCheck::of_process`]), as every HTTPS client of
/// Node's that names neither `ca` nor `rejectUnauthorized`. Its requests take the outbound
/// proxy the settings name for them ([`through_the_outbound_proxy`]). Which addresses the
/// client connects to is said afterwards ([`crate::pinned_client`]).
pub fn trusting_process_roots(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    through_the_outbound_proxy(with_process_roots(builder))
}

/// The same with its proxy left as it is: for the host agent and the command line, which read
/// their proxies by rules of their own, and for a client whose proxy is chosen apart.
pub fn with_process_roots(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    reqwests::trusting(going_through_addresses(builder), None)
}

/// `builder`, trusting `roots` and checking as `check` says, for a client that has either of its
/// own. Its proxy is left as it is, as [`with_process_roots`] leaves it.
pub fn with_roots(
    builder: reqwest::ClientBuilder,
    check: CertificateCheck,
    roots: &TrustRoots,
) -> reqwest::ClientBuilder {
    match node_tls_config_with(check, roots) {
        Ok(tls) => tls.onto(builder),
        // It is the TLS of no library reqwest knows, so no client is made.
        Err(error) => builder.use_preconfigured_tls(error),
    }
}

/// `builder`, trusting the certificates of the PEM `bundle` alone, read up to
/// the first that cannot be, as a client of Node's given `bundle` as its `ca`
/// trusts them: in place of this process's roots, the web PKI's and
/// `NODE_EXTRA_CA_CERTS`'s alike. A bundle that holds none trusts nothing. The
/// installation says here too whether it checks at all, and which outbound
/// proxy the requests take, as [`trusting_process_roots`]'s do.
pub fn trusting_only(builder: reqwest::ClientBuilder, bundle: &[u8]) -> reqwest::ClientBuilder {
    let builder = through_the_outbound_proxy(going_through_addresses(builder));
    reqwests::trusting(builder, Some(&Roots::of_pem(bundle)))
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

/// A version of TLS, the oldest first, as `minVersion` and `maxVersion` name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Version {
    Ssl3,
    Tls10,
    Tls11,
    Tls12,
    Tls13,
}

impl Version {
    fn named(name: &str) -> Result<Self, String> {
        match name {
            "SSLv3" => Ok(Self::Ssl3),
            "TLSv1" => Ok(Self::Tls10),
            "TLSv1.1" => Ok(Self::Tls11),
            "TLSv1.2" => Ok(Self::Tls12),
            "TLSv1.3" => Ok(Self::Tls13),
            other => Err(format!("Invalid TLS version '{other}'")),
        }
    }
}

impl TlsOptions {
    /// The lowest and the highest version `minVersion`, `maxVersion` and
    /// `secureProtocol` allow: TLS 1.2 and 1.3 unless they say otherwise.
    fn versions(&self) -> Result<(Version, Version), String> {
        let (default_min, default_max) = (Version::Tls12, Version::Tls13);
        if let Some(method) = self.secure_protocol.as_deref() {
            if self.min_version.is_some() || self.max_version.is_some() {
                return Err(
                    "Cannot set secureProtocol together with minVersion or maxVersion".to_string(),
                );
            }
            let version = match method.replace("_client_method", "_method").as_str() {
                "TLS_method" | "SSLv23_method" => return Ok((default_min, default_max)),
                "TLSv1_3_method" => Version::Tls13,
                "TLSv1_2_method" => Version::Tls12,
                "TLSv1_1_method" => Version::Tls11,
                "TLSv1_method" => Version::Tls10,
                "SSLv3_method" => Version::Ssl3,
                _ => return Err(format!("Unknown secureProtocol '{method}'")),
            };
            if version < default_min {
                return Err(format!(
                    "Unsupported TLS protocol '{method}': only TLSv1.2 and TLSv1.3 are supported"
                ));
            }
            return Ok((version, version));
        }
        let read =
            |name: &Option<String>, default| name.as_deref().map_or(Ok(default), Version::named);
        let (min, max) = (
            read(&self.min_version, default_min)?,
            read(&self.max_version, default_max)?,
        );
        if min > max {
            return Err("minVersion cannot be greater than maxVersion".to_string());
        }
        Ok((min, max))
    }

    /// The versions they allow. OpenSSL has none before TLS 1.0, and rustls none before 1.2.
    fn with_the_versions(&self) -> Result<Options, String> {
        let known = |version| match version {
            Version::Ssl3 | Version::Tls10 => library::Version::Tls10,
            Version::Tls11 => library::Version::Tls11,
            Version::Tls12 => library::Version::Tls12,
            Version::Tls13 => library::Version::Tls13,
        };
        let (min, max) = self.versions()?;
        Ok(Options {
            min_version: Some(known(min)),
            max_version: Some(known(max)),
            ..Options::default()
        })
    }

    /// The certificate the client shows, if it shows any.
    fn identity(&self) -> Result<Option<Identity>, String> {
        let Some((certificates, key)) = self.client_pems()? else {
            return Ok(None);
        };
        let passphrase = self.passphrase.as_deref();
        let read = Identity::from_pem(certificates.as_bytes(), key.as_bytes(), passphrase);
        read.map(Some).map_err(words)
    }

    /// The certificates and keys of the client, each as one PEM text, if it
    /// shows any.
    fn client_pems(&self) -> Result<Option<(String, String)>, String> {
        if self.pfx.is_some() {
            return Err(
                "PKCS#12 (pfx) client bundles are not supported; supply PEM cert and key instead"
                    .to_string(),
            );
        }
        match (self.cert_pems.is_empty(), self.key_pems.is_empty()) {
            (true, true) => Ok(None),
            (false, false) => Ok(Some((self.cert_pems.join("\n"), self.key_pems.join("\n")))),
            _ => Err("TLS client certificate requires both cert and key".to_string()),
        }
    }

    /// The protocols offered (ALPN): `http/1.1` unless others are named.
    fn offered(&self) -> Vec<Vec<u8>> {
        match self.alpn_protocols.is_empty() {
            true => vec![b"http/1.1".to_vec()],
            false => self.alpn_protocols.clone(),
        }
    }
}
