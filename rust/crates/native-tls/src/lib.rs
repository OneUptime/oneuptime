//! The crate `native-tls` for this workspace. `[patch.crates-io]` puts it in place of the
//! original, so that the libraries that make their TLS connections through that one (reqwest,
//! sqlx, fred, tiberius) make them with [`ou_tls`]: at the level of all others, trusting this
//! process's roots unless told otherwise. The original has no way to set either.
//!
//! It has the part of the original's interface those libraries use. Where they hand it more
//! than the original reads, it reads all: every certificate of a PEM text, and a private key
//! in any form.

use ou_tls::{
    BlockingStream, Check, Connector, Handshake, Options, Roots, TlsError, Unfinished, Version,
};
use std::error;
use std::fmt;
use std::io::{self, Read, Write};
use std::result;

pub type Result<T> = result::Result<T, Error>;

/// Why a connection was not made. Its words are those of the error inside.
pub struct Error(io::Error);

impl Error {
    /// The error inside: one of the network, or one that holds an [`ou_tls::TlsError`]. It is no
    /// `source`, or whoever prints an error with its causes would print the same words twice.
    pub fn get_ref(&self) -> &io::Error {
        &self.0
    }
}

impl error::Error for Error {}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl fmt::Debug for Error {
    /// The words, and the code after them: fred keeps nothing of an error but this.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)?;
        match TlsError::of(&self.0).and_then(TlsError::code) {
            Some(code) => write!(f, " ({code})"),
            None => Ok(()),
        }
    }
}

impl From<TlsError> for Error {
    fn from(error: TlsError) -> Self {
        Self(error.into())
    }
}

/// The certificate a client shows a server that asks for one, with its key.
#[derive(Clone, Debug)]
pub struct Identity(ou_tls::Identity);

impl Identity {
    pub fn from_pkcs12(der: &[u8], password: &str) -> Result<Self> {
        Ok(Self(ou_tls::Identity::from_pkcs12(der, password)?))
    }

    pub fn from_pkcs8(pem: &[u8], key: &[u8]) -> Result<Self> {
        Ok(Self(ou_tls::Identity::from_pem(pem, key, None)?))
    }
}

/// Certificates in DER: one, or all of a PEM text.
#[derive(Clone)]
pub struct Certificate(Vec<Vec<u8>>);

impl fmt::Debug for Certificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Certificate({})", self.0.len())
    }
}

impl Certificate {
    pub fn from_der(der: &[u8]) -> Result<Self> {
        Self::read(&Roots::of_der([der]))
    }

    pub fn from_pem(pem: &[u8]) -> Result<Self> {
        Self::read(&Roots::of_pem(pem))
    }

    fn read(roots: &Roots) -> Result<Self> {
        let certificates = roots.der();
        if certificates.is_empty() {
            let reason = "it holds no certificate that can be read".to_string();
            return Err(TlsError::Setup(reason).into());
        }
        Ok(Self(certificates))
    }

    /// The certificate, the first of several.
    pub fn to_der(&self) -> Result<Vec<u8>> {
        Ok(self.0.first().cloned().unwrap_or_default())
    }
}

/// A version of TLS.
#[derive(Debug, Clone, Copy)]
pub enum Protocol {
    /// As [`Protocol::Tlsv10`]: OpenSSL has no older one.
    Sslv3,
    Tlsv10,
    Tlsv11,
    Tlsv12,
    Tlsv13,
}

impl Protocol {
    fn version(self) -> Version {
        match self {
            Self::Sslv3 | Self::Tlsv10 => Version::Tls10,
            Self::Tlsv11 => Version::Tls11,
            Self::Tlsv12 => Version::Tls12,
            Self::Tlsv13 => Version::Tls13,
        }
    }
}

/// What a [`TlsConnector`] is made with.
#[derive(Debug, Clone, Default)]
pub struct TlsConnectorBuilder {
    identity: Option<Identity>,
    min_protocol: Option<Protocol>,
    max_protocol: Option<Protocol>,
    roots: Vec<Certificate>,
    /// Whether this process's roots are trusted, if that was said.
    built_in_roots: Option<bool>,
    no_check: bool,
    no_name_check: bool,
    no_sni: bool,
    alpn: Vec<Vec<u8>>,
}

impl TlsConnectorBuilder {
    pub fn identity(&mut self, identity: Identity) -> &mut Self {
        self.identity = Some(identity);
        self
    }

    /// The lowest version. `None` is TLS 1.2.
    pub fn min_protocol_version(&mut self, protocol: Option<Protocol>) -> &mut Self {
        self.min_protocol = protocol;
        self
    }

    /// The highest version. `None` is TLS 1.3.
    pub fn max_protocol_version(&mut self, protocol: Option<Protocol>) -> &mut Self {
        self.max_protocol = protocol;
        self
    }

    /// Trusts `cert`, and this process's roots no longer unless
    /// [`TlsConnectorBuilder::disable_built_in_roots`] keeps them, as reqwest has it do. sqlx and
    /// tiberius only add, and what they add is the CA a person named for one server. Node trusted
    /// that one alone.
    pub fn add_root_certificate(&mut self, cert: Certificate) -> &mut Self {
        self.roots.push(cert);
        self
    }

    /// Whether to trust the certificates added alone, or this process's roots as well.
    pub fn disable_built_in_roots(&mut self, disable: bool) -> &mut Self {
        self.built_in_roots = Some(!disable);
        self
    }

    pub fn request_alpns(&mut self, protocols: &[&str]) -> &mut Self {
        self.alpn = protocols
            .iter()
            .map(|name| name.as_bytes().to_vec())
            .collect();
        self
    }

    pub fn danger_accept_invalid_certs(&mut self, accept_invalid_certs: bool) -> &mut Self {
        self.no_check = accept_invalid_certs;
        self
    }

    pub fn use_sni(&mut self, use_sni: bool) -> &mut Self {
        self.no_sni = !use_sni;
        self
    }

    pub fn danger_accept_invalid_hostnames(&mut self, accept_invalid_hostnames: bool) -> &mut Self {
        self.no_name_check = accept_invalid_hostnames;
        self
    }

    pub fn build(&self) -> Result<TlsConnector> {
        let built_in = match self.built_in_roots.unwrap_or(self.roots.is_empty()) {
            true => Roots::of_process(),
            false => Roots::of_der([]),
        };
        let added = self.roots.iter().flat_map(|added| &added.0);
        let options = Options {
            check: match (self.no_check, self.no_name_check) {
                (true, _) => Check::Skipped,
                (false, true) => Check::ChainOnly,
                (false, false) => Check::Required,
            },
            identity: self.identity.clone().map(|identity| identity.0),
            min_version: self.min_protocol.map(Protocol::version),
            max_version: self.max_protocol.map(Protocol::version),
            alpn: self.alpn.clone(),
            server_name: self.no_sni.then(String::new),
            ..Options::default()
        };
        let roots = built_in.with_der(added.map(Vec::as_slice));
        Ok(TlsConnector(Connector::new(&roots, options)?))
    }
}

/// Makes TLS connections.
#[derive(Clone, Debug)]
pub struct TlsConnector(Connector);

impl From<Connector> for TlsConnector {
    /// For a client that is given its connector ready made (reqwest's `use_preconfigured_tls`).
    fn from(connector: Connector) -> Self {
        Self(connector)
    }
}

impl TlsConnector {
    pub fn new() -> Result<Self> {
        Self::builder().build()
    }

    pub fn builder() -> TlsConnectorBuilder {
        TlsConnectorBuilder::default()
    }

    /// Makes `stream`, a connection to `domain`, one of TLS.
    pub fn connect<S>(
        &self,
        domain: &str,
        stream: S,
    ) -> result::Result<TlsStream<S>, HandshakeError<S>>
    where
        S: Read + Write,
    {
        step(self.0.connect_blocking(domain, stream))
    }
}

fn step<S>(
    step: result::Result<BlockingStream<S>, Unfinished<S>>,
) -> result::Result<TlsStream<S>, HandshakeError<S>> {
    step.map(TlsStream).map_err(|unfinished| match unfinished {
        Unfinished::Failed(error) => HandshakeError::Failure(Error(error)),
        Unfinished::Waiting(handshake) => {
            HandshakeError::WouldBlock(MidHandshakeTlsStream(handshake))
        }
    })
}

/// A handshake that waits for its stream.
#[derive(Debug)]
pub struct MidHandshakeTlsStream<S>(Handshake<S>);

impl<S> MidHandshakeTlsStream<S> {
    pub fn get_ref(&self) -> &S {
        self.0.get_ref()
    }

    pub fn get_mut(&mut self) -> &mut S {
        self.0.get_mut()
    }
}

impl<S: Read + Write> MidHandshakeTlsStream<S> {
    /// Takes the handshake up where it stopped.
    pub fn handshake(self) -> result::Result<TlsStream<S>, HandshakeError<S>> {
        step(self.0.go_on())
    }
}

/// A handshake that did not come to its end.
#[derive(Debug)]
pub enum HandshakeError<S> {
    Failure(Error),
    /// The stream was not ready.
    WouldBlock(MidHandshakeTlsStream<S>),
}

impl<S: fmt::Debug> error::Error for HandshakeError<S> {}

impl<S> fmt::Display for HandshakeError<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failure(error) => error.fmt(f),
            Self::WouldBlock(_) => f.write_str("the handshake waits for its connection"),
        }
    }
}

/// A TLS connection.
#[derive(Debug)]
pub struct TlsStream<S>(BlockingStream<S>);

impl<S> TlsStream<S> {
    pub fn get_ref(&self) -> &S {
        self.0.get_ref()
    }

    pub fn get_mut(&mut self) -> &mut S {
        self.0.get_mut()
    }
}

impl<S: Read + Write> TlsStream<S> {
    /// How many decrypted bytes wait to be read.
    pub fn buffered_read_size(&self) -> Result<usize> {
        Ok(self.0.buffered())
    }

    /// The server's own certificate.
    pub fn peer_certificate(&self) -> Result<Option<Certificate>> {
        let own = self.0.session().certificates().into_iter().next();
        Ok(own.map(|der| Certificate(vec![der])))
    }

    /// The protocol the server chose of those requested.
    pub fn negotiated_alpn(&self) -> Result<Option<Vec<u8>>> {
        Ok(self.0.session().alpn().map(<[u8]>::to_vec))
    }

    /// What binds a login to this connection (`tls-server-end-point`, RFC 5929). It is never
    /// there: none of the libraries asks for it.
    pub fn tls_server_end_point(&self) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }

    /// Tells the server that nothing more will be sent.
    pub fn shutdown(&mut self) -> io::Result<()> {
        self.0.shutdown()
    }
}

impl<S: Read + Write> Read for TlsStream<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl<S: Read + Write> Write for TlsStream<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// The server's side. tokio-native-tls and async-native-tls name the type. There is none here:
/// incoming TLS is oneuptime-ingress's, on rustls.
#[derive(Clone, Debug)]
pub enum TlsAcceptor {}

impl TlsAcceptor {
    /// Always an error.
    pub fn new(_identity: Identity) -> Result<Self> {
        let reason = "this crate has no server's side".to_string();
        Err(ou_tls::TlsError::Setup(reason).into())
    }

    pub fn accept<S>(&self, _stream: S) -> result::Result<TlsStream<S>, HandshakeError<S>>
    where
        S: Read + Write,
    {
        match *self {}
    }
}
