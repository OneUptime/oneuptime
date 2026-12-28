//! What a client makes its TLS connections with.

use crate::blocking::{BlockingStream, Handshake, Unfinished};
use crate::check::Judge;
use crate::error::TlsError;
use crate::limits::Limits;
use crate::options::{Check, Offer, Options};
use crate::roots::Roots;
use crate::stream::TlsStream;
use crate::wire::Wire;
use openssl::ssl::{Ssl, SslContext};
use openssl::x509::X509;
use ou_connect::Host;
use std::io::{self, Read, Write};
use std::pin::Pin;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};

/// Makes TLS connections to servers, all with the same trust and the same options. A clone is
/// cheap and shares both.
#[derive(Debug, Clone)]
pub struct Connector {
    context: SslContext,
    /// The authorities among those trusted that are so for some names alone.
    limited: Arc<[(X509, Limits)]>,
    options: Arc<Options>,
    offer: Arc<Offer>,
}

impl Connector {
    /// A connector whose servers are checked against `roots`. Options OpenSSL cannot use (a key
    /// that is not the certificate's, a cipher list without a cipher) are an error here, not at
    /// the first connection.
    pub fn new(roots: &Roots, options: Options) -> Result<Self, TlsError> {
        let connector = Self {
            context: roots.context(options.groups.as_deref())?,
            limited: roots.limited(),
            offer: Arc::new(Offer::of(&options)?),
            options: Arc::new(options),
        };
        connector.prepare()?;
        Ok(connector)
    }

    /// The same, offering `protocols` (ALPN) in place of its own.
    pub fn offering(&self, protocols: Vec<Vec<u8>>) -> Result<Self, TlsError> {
        let options = Options {
            alpn: protocols,
            ..(*self.options).clone()
        };
        Ok(Self {
            context: self.context.clone(),
            limited: Arc::clone(&self.limited),
            offer: Arc::new(Offer::of(&options)?),
            options: Arc::new(options),
        })
    }

    /// Makes `stream`, a connection to `host`, one of TLS. The caller sets the time limit.
    pub async fn connect<S>(&self, host: &str, stream: S) -> io::Result<TlsStream<S>>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let (ssl, judge) = self.session(host)?;
        let mut stream = tokio_openssl::SslStream::new(ssl, Wire::new(stream))
            .map_err(|errors| TlsError::of_setup(&errors))?;
        if let Err(error) = Pin::new(&mut stream).connect().await {
            return Err(judge.stopped(stream.ssl()).because(error));
        }
        let problem = judge.done(stream.ssl())?;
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
        let (ssl, judge) = self
            .session(host)
            .map_err(|error| Unfinished::Failed(error.into()))?;
        Handshake::start(ssl, stream, judge)
    }

    /// OpenSSL's side of a connection to `host`, and the judge of the server's certificates.
    fn session(&self, host: &str) -> Result<(Ssl, Judge), TlsError> {
        let mut ssl = self.prepare()?;
        let (name, asked_for) = match self.options.server_name.as_deref() {
            None => (host, true),
            Some("") => (host, false),
            Some(name) => (name, true),
        };
        let host = Host::read(name).ok_or_else(|| TlsError::NoName(name.to_string()));
        match &host {
            // An address is never asked for by name (RFC 6066).
            Ok(Host::Dns(name)) if asked_for => ssl
                .set_hostname(name)
                .map_err(|errors| TlsError::of_setup(&errors))?,
            Err(no_name) if self.options.check == Check::Required => return Err(no_name.clone()),
            _ => {}
        }
        let judge = Judge::watch(&mut ssl, &self.options, host, Arc::clone(&self.limited));
        Ok((ssl, judge))
    }

    fn prepare(&self) -> Result<Ssl, TlsError> {
        let prepared = Ssl::new(&self.context).and_then(|mut ssl| {
            self.offer.make(&mut ssl)?;
            if let Some(identity) = &self.options.identity {
                identity.show(&mut ssl)?;
            }
            Ok(ssl)
        });
        prepared.map_err(|errors| TlsError::of_setup(&errors))
    }
}
