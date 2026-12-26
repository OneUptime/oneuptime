//! What a client may ask of its connections beyond the level all have.

use crate::error::TlsError;
use crate::identity::Identity;
use crate::stream::Session;
use openssl::error::ErrorStack;
use openssl::ssl::{cipher_name, SslRef, SslVersion, StatusType};
use std::fmt;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// What a connection asks of the server's certificate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Check {
    /// Something trusted signed it, and it names the host.
    #[default]
    Required,
    /// Something trusted signed it, for whatever host (`verify-ca` of PostgreSQL).
    ChainOnly,
    /// Nothing: any certificate is taken, as Node does with `rejectUnauthorized: false`.
    /// [`crate::TlsStream::problem`] says what the check would have found.
    Skipped,
}

impl Check {
    /// What this process asks where nothing else is said: [`Check::Required`], or with
    /// `NODE_TLS_REJECT_UNAUTHORIZED=0` nothing, as Node's clients did (#17957). A client that
    /// Node told to check, or not to, names that instead. The setting is read once.
    pub fn of_process() -> Self {
        static PROCESS: OnceLock<Check> = OnceLock::new();
        *PROCESS.get_or_init(|| match std::env::var_os("NODE_TLS_REJECT_UNAUTHORIZED") {
            Some(set) if set == "0" => Self::Skipped,
            _ => Self::Required,
        })
    }
}

/// A version of TLS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Version {
    /// Reached only with a cipher list of security level 0 (`DEFAULT:@SECLEVEL=0`), as in Node.
    Tls10,
    /// As [`Version::Tls10`].
    Tls11,
    Tls12,
    Tls13,
}

impl Version {
    fn of_openssl(self) -> SslVersion {
        match self {
            Self::Tls10 => SslVersion::TLS1,
            Self::Tls11 => SslVersion::TLS1_1,
            Self::Tls12 => SslVersion::TLS1_2,
            Self::Tls13 => SslVersion::TLS1_3,
        }
    }
}

/// How a client's connections differ from the level all have.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub check: Check,
    /// The certificate the client shows a server that asks for one.
    pub identity: Option<Identity>,
    /// Ciphers in place of Node's own, as Node's `ciphers` option has them. Without one of TLS
    /// 1.3 among them that version keeps its own.
    pub ciphers: Option<String>,
    /// The key exchanges in place of Node's own, by OpenSSL's names with colons between them,
    /// or `auto` for those (Node's `ecdhCurve`).
    pub groups: Option<String>,
    pub min_version: Option<Version>,
    pub max_version: Option<Version>,
    /// The protocols offered over the connection (ALPN), the preferred first.
    pub alpn: Vec<Vec<u8>>,
    /// The name asked for and checked in place of the host. An empty one asks for no name.
    pub server_name: Option<String>,
    /// Whether to ask the server for the OCSP response of its certificate (Node's
    /// `requestOCSP`), which [`Session::ocsp_response`] then has.
    pub ocsp: bool,
    pub watcher: Option<Watcher>,
}

/// Is shown every connection a [`crate::Connector`] makes, and how long its handshake took,
/// before anything is sent over it: for a client whose connections are out of reach, as those
/// inside reqwest are.
#[derive(Clone)]
pub struct Watcher(Arc<dyn Fn(Session<'_>, Duration) + Send + Sync>);

impl fmt::Debug for Watcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Watcher")
    }
}

impl Watcher {
    pub fn new(watch: impl Fn(Session<'_>, Duration) + Send + Sync + 'static) -> Self {
        Self(Arc::new(watch))
    }

    pub(crate) fn show(&self, session: Session<'_>, took: Duration) {
        (self.0)(session, took);
    }
}

/// The ciphers and versions of [`Options`], as OpenSSL takes them.
#[derive(Debug, Clone)]
pub(crate) struct Offer {
    /// Those of TLS 1.2 and below, and those of TLS 1.3, where the client names its own.
    ciphers: Option<(String, String)>,
    min: Version,
    max: Version,
    alpn: Vec<u8>,
    ocsp: bool,
}

impl Offer {
    pub(crate) fn of(options: &Options) -> Result<Self, TlsError> {
        let mut offer = Self {
            // Node takes an empty list as none.
            ciphers: (options.ciphers.as_deref())
                .filter(|ciphers| !ciphers.is_empty())
                .map(split)
                .transpose()?,
            min: options.min_version.unwrap_or(Version::Tls12),
            max: options.max_version.unwrap_or(Version::Tls13),
            alpn: alpn(&options.alpn)?,
            ocsp: options.ocsp,
        };
        // As Node does: ciphers of TLS 1.3 alone leave the older versions out.
        if (offer.ciphers.as_ref()).is_some_and(|(older, _)| older.is_empty()) {
            offer.min = offer.min.max(Version::Tls13);
        }
        if offer.min > offer.max {
            return Err(TlsError::Setup(
                "no TLS version is left between the lowest and the highest set".to_string(),
            ));
        }
        Ok(offer)
    }

    pub(crate) fn make(&self, ssl: &mut SslRef) -> Result<(), ErrorStack> {
        ssl.set_min_proto_version(Some(self.min.of_openssl()))?;
        ssl.set_max_proto_version(Some(self.max.of_openssl()))?;
        if let Some((older, tls13)) = &self.ciphers {
            if !older.is_empty() {
                ssl.set_cipher_list(older)?;
            }
            if !tls13.is_empty() {
                ssl.set_ciphersuites(tls13)?;
            }
        }
        if !self.alpn.is_empty() {
            ssl.set_alpn_protos(&self.alpn)?;
        }
        if self.ocsp {
            ssl.set_status_type(StatusType::OCSP)?;
        }
        Ok(())
    }
}

/// Node's reading of a `ciphers` option: names that start with `TLS_` are those of TLS 1.3, the
/// others an OpenSSL cipher list. A standard name of a TLS 1.2 cipher (`TLS_..._WITH_...`) is
/// taken too, as the server before this one took it.
fn split(ciphers: &str) -> Result<(String, String), TlsError> {
    /// OpenSSL's name for a cipher it does not know.
    const UNKNOWN: &str = "(NONE)";
    let mut older = Vec::new();
    let mut tls13 = Vec::new();
    without_nul(ciphers)?;
    for cipher in ciphers.split(':').filter(|cipher| !cipher.is_empty()) {
        // What stands before a name says what to do with it: `!` leaves it out.
        let name = cipher.trim_start_matches(['!', '-', '+']);
        if name.contains("_WITH_") {
            let known = cipher_name(name);
            if known != UNKNOWN {
                older.push(cipher.replace(name, known));
            }
        } else if cipher.starts_with("TLS_") {
            tls13.push(cipher);
        } else if !cipher.starts_with("!TLS_") {
            older.push(cipher.to_string());
        }
    }
    if older.is_empty() && tls13.is_empty() {
        return Err(TlsError::Setup("no cipher match".to_string()));
    }
    Ok((older.join(":"), tls13.join(":")))
}

/// Refuses a `text` with a NUL character, on which the openssl crate panics.
pub(crate) fn without_nul(text: &str) -> Result<(), TlsError> {
    match text.contains('\0') {
        true => Err(TlsError::Setup(
            "a setting holds a NUL character".to_string(),
        )),
        false => Ok(()),
    }
}

/// `protocols` as the ALPN extension writes them: each after its length.
fn alpn(protocols: &[Vec<u8>]) -> Result<Vec<u8>, TlsError> {
    let mut written = Vec::new();
    for protocol in protocols {
        match u8::try_from(protocol.len()) {
            Ok(length) if length > 0 => written.push(length),
            _ => {
                return Err(TlsError::Setup(
                    "the name of an ALPN protocol has 1 to 255 bytes".to_string(),
                ))
            }
        }
        written.extend_from_slice(protocol);
    }
    Ok(written)
}
