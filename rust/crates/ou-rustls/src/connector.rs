//! What a client makes its TLS connections with.

use crate::check::ServerCheck;
use crate::ciphers;
use crate::dhe;
use crate::error::TlsError;
use crate::options::{Check, Options, Version};
use crate::roots::Roots;
use crate::stream::{BlockingStream, Handshake, Session, TlsStream, Unfinished};
use ou_connect::Host;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, SupportedProtocolVersion};
use std::fmt::Display;
use std::io::{self, Read, Write};
use std::net::Ipv4Addr;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};

/// Makes TLS connections to servers, all with the same trust and the same options. A clone is
/// cheap and shares both.
#[derive(Debug, Clone)]
pub struct Connector {
    config: Arc<ClientConfig>,
    check: Arc<ServerCheck>,
    options: Arc<Options>,
}

impl Connector {
    /// A connector whose servers are checked against `roots`. Options rustls cannot use (a key
    /// that is not the certificate's, a cipher list without a cipher) are an error here, not at
    /// the first connection.
    pub fn new(roots: &Roots, options: Options) -> Result<Self, TlsError> {
        let unusable = |error: &dyn Display| TlsError::Setup(error.to_string());
        if let Some(name) = options.name().filter(|name| Host::read(name).is_none()) {
            return Err(unusable(&format!("Invalid TLS servername '{name}'")));
        }
        let mut provider = aws_lc_rs::default_provider();
        if options.mysql {
            provider.cipher_suites.extend(dhe::suites());
            provider.kx_groups.push(&dhe::OfMySql);
        }
        let mut versions = versions(&options)?;
        if let Some(ciphers) = &options.ciphers {
            provider.cipher_suites =
                ciphers::chosen(&provider.cipher_suites, ciphers).map_err(TlsError::Setup)?;
            versions.retain(|version| {
                let mut suites = provider.cipher_suites.iter();
                suites.any(|suite| suite.version() == *version)
            });
            if versions.is_empty() {
                return Err(TlsError::Setup("no cipher match".to_string()));
            }
        }
        let algorithms = provider.signature_verification_algorithms;
        let check = Arc::new(ServerCheck::new(roots, &options, algorithms));
        let config = ClientConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&versions)
            .map_err(|error| unusable(&error))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::clone(&check) as _);
        let mut config = match &options.identity {
            Some(identity) => {
                let (chain, key) = identity.parts();
                let config = config.with_client_auth_cert(chain, key);
                config.map_err(|error| unusable(&error))?
            }
            None => config.with_no_client_auth(),
        };
        config.alpn_protocols.clone_from(&options.alpn);
        // An address is never asked for by name (RFC 6066).
        let name = options.server_name.as_deref();
        config.enable_sni = name.is_none_or(|name| matches!(Host::read(name), Some(Host::Dns(_))));
        Ok(Self {
            config: Arc::new(config),
            check,
            options: Arc::new(options),
        })
    }

    /// The same, offering `protocols` (ALPN) in place of its own.
    pub fn offering(&self, protocols: Vec<Vec<u8>>) -> Result<Self, TlsError> {
        let mut config = (*self.config).clone();
        config.alpn_protocols.clone_from(&protocols);
        Ok(Self {
            config: Arc::new(config),
            check: Arc::clone(&self.check),
            options: Arc::new(Options {
                alpn: protocols,
                ..(*self.options).clone()
            }),
        })
    }

    /// The same as rustls has it, for a library that makes its connections itself. The host it
    /// is given is asked for by name, and [`Options::server_name`] checked.
    pub fn config(&self) -> ClientConfig {
        (*self.config).clone()
    }

    /// Makes `stream`, a connection to `host`, one of TLS. The caller sets the time limit.
    pub async fn connect<S>(&self, host: &str, stream: S) -> io::Result<TlsStream<S>>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let name = self.asked_for(host)?;
        let connector = tokio_rustls::TlsConnector::from(Arc::clone(&self.config));
        let connected = connector.connect(name, stream).await;
        let stream = connected.map_err(TlsError::of_handshake)?;
        let problem = self.unchecked(Session::of(stream.get_ref().1), host);
        Ok(TlsStream::new(stream, problem))
    }

    /// As [`Connector::connect`], for a stream that is read and written in place. One that is
    /// not ready answers `WouldBlock`, and the handshake goes on with [`Handshake::go_on`].
    pub fn connect_blocking<S>(
        &self,
        host: &str,
        stream: S,
    ) -> Result<BlockingStream<S>, Unfinished<S>>
    where
        S: Read + Write,
    {
        let failed = |error: TlsError| Unfinished::Failed(error.into());
        let name = self.asked_for(host).map_err(failed)?;
        let connection = ClientConnection::new(Arc::clone(&self.config), name)
            .map_err(|error| failed(TlsError::of_rustls(&error)))?;
        Handshake::start(Box::new(connection), stream, self.clone(), host.to_string())
    }

    /// The name a server for `host` is asked for by.
    fn asked_for(&self, host: &str) -> Result<ServerName<'static>, TlsError> {
        let text = self.options.name().unwrap_or(host);
        let name = Host::read(text).and_then(|host| ServerName::try_from(host.to_string()).ok());
        match name {
            Some(name) => Ok(name),
            None if self.options.check == Check::Required => {
                Err(TlsError::NoName(text.to_string()))
            }
            // Nobody asks what the certificate names. An address is not told to the server.
            None => Ok(ServerName::IpAddress(Ipv4Addr::UNSPECIFIED.into())),
        }
    }

    /// What the check would have found wrong with the certificates `session` has, where the
    /// connection to `host` went without.
    pub(crate) fn unchecked(&self, session: Session<'_>, host: &str) -> Option<TlsError> {
        if self.options.check != Check::Skipped {
            return None;
        }
        let (own, others) = session.shown()?;
        self.check.problem(own, others, host, UnixTime::now())
    }
}

/// The versions of TLS `options` allow.
fn versions(options: &Options) -> Result<Vec<&'static SupportedProtocolVersion>, TlsError> {
    let min = options.min_version.unwrap_or(Version::Tls12);
    let max = options.max_version.unwrap_or(Version::Tls13);
    let versions: Vec<_> = [
        (Version::Tls13, &rustls::version::TLS13),
        (Version::Tls12, &rustls::version::TLS12),
    ]
    .into_iter()
    .filter(|(version, _)| (min..=max).contains(version))
    .map(|(_, version)| version)
    .collect();
    if versions.is_empty() {
        return Err(TlsError::Setup(
            "No supported TLS protocol versions match minVersion/maxVersion (only TLSv1.2 and TLSv1.3 are supported)"
                .to_string(),
        ));
    }
    Ok(versions)
}
