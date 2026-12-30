//! A connection that stands, and a handshake that waits for its stream.

use crate::connector::Connector;
use crate::error::TlsError;
use rustls::pki_types::CertificateDer;
use rustls::ClientConnection;
use std::fmt;
use std::io::{self, Read, Write};
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// A TLS connection to a server whose certificate was checked as its [`Connector`] says.
#[derive(Debug)]
pub struct TlsStream<S> {
    inner: tokio_rustls::client::TlsStream<S>,
    problem: Option<TlsError>,
}

impl<S> TlsStream<S> {
    pub(crate) fn new(
        inner: tokio_rustls::client::TlsStream<S>,
        problem: Option<TlsError>,
    ) -> Self {
        Self { inner, problem }
    }

    /// What the two sides agreed on, and what the server showed.
    pub fn session(&self) -> Session<'_> {
        Session::of(self.inner.get_ref().1)
    }

    /// What [`crate::Check::Required`] would have refused the server for, on a connection made
    /// with [`crate::Check::Skipped`].
    pub fn problem(&self) -> Option<&TlsError> {
        self.problem.as_ref()
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for TlsStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let read = Pin::new(&mut self.inner).poll_read(cx, buf);
        read.map_err(TlsError::told)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for TlsStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.inner).poll_write(cx, buf);
        written.map_err(TlsError::told)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let flushed = Pin::new(&mut self.inner).poll_flush(cx);
        flushed.map_err(TlsError::told)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let ended = Pin::new(&mut self.inner).poll_shutdown(cx);
        ended.map_err(TlsError::told)
    }
}

/// What the two sides of a connection agreed on, and what the server showed.
#[derive(Debug, Clone, Copy)]
pub struct Session<'a>(&'a ClientConnection);

impl<'a> Session<'a> {
    pub(crate) fn of(connection: &'a ClientConnection) -> Self {
        Self(connection)
    }

    /// The protocol the server chose of those offered (ALPN).
    pub fn alpn(self) -> Option<&'a [u8]> {
        self.0.alpn_protocol()
    }

    /// The certificates the server sent, its own first, each as DER.
    pub fn certificates(self) -> Vec<Vec<u8>> {
        let shown = self.0.peer_certificates().unwrap_or_default();
        shown
            .iter()
            .map(|certificate| certificate.to_vec())
            .collect()
    }

    /// The server's own certificate, and those it sent with it.
    pub(crate) fn shown(
        self,
    ) -> Option<(&'a CertificateDer<'static>, &'a [CertificateDer<'static>])> {
        self.0.peer_certificates()?.split_first()
    }
}

/// A handshake that did not come to its end.
#[derive(Debug)]
pub enum Unfinished<S> {
    /// It failed.
    Failed(io::Error),
    /// The stream was not ready.
    Waiting(Handshake<S>),
}

/// A handshake that waits for its stream.
pub struct Handshake<S> {
    connection: Box<ClientConnection>,
    stream: S,
    by: Connector,
    host: String,
}

impl<S: fmt::Debug> fmt::Debug for Handshake<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Handshake").field(&self.stream).finish()
    }
}

impl<S: Read + Write> Handshake<S> {
    pub(crate) fn start(
        connection: Box<ClientConnection>,
        stream: S,
        by: Connector,
        host: String,
    ) -> Result<BlockingStream<S>, Unfinished<S>> {
        let handshake = Self {
            connection,
            stream,
            by,
            host,
        };
        handshake.go_on()
    }

    /// Takes the handshake up where it stopped.
    pub fn go_on(mut self) -> Result<BlockingStream<S>, Unfinished<S>> {
        match self.connection.complete_io(&mut self.stream) {
            Ok(_) => Ok(BlockingStream {
                problem: (self.by).unchecked(Session::of(&self.connection), &self.host),
                connection: self.connection,
                stream: self.stream,
            }),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                Err(Unfinished::Waiting(self))
            }
            Err(error) => Err(Unfinished::Failed(TlsError::of_handshake(error))),
        }
    }
}

impl<S> Handshake<S> {
    /// The connection underneath.
    pub fn get_ref(&self) -> &S {
        &self.stream
    }

    /// The connection underneath.
    pub fn get_mut(&mut self) -> &mut S {
        &mut self.stream
    }
}

/// A TLS connection over a stream that is read and written in place, for the libraries that make
/// their own: sqlx reaches them through this workspace's `native-tls`.
#[derive(Debug)]
pub struct BlockingStream<S> {
    connection: Box<ClientConnection>,
    stream: S,
    problem: Option<TlsError>,
}

impl<S> BlockingStream<S> {
    /// What the two sides agreed on, and what the server showed.
    pub fn session(&self) -> Session<'_> {
        Session::of(&self.connection)
    }

    /// As [`TlsStream::problem`].
    pub fn problem(&self) -> Option<&TlsError> {
        self.problem.as_ref()
    }

    /// The connection underneath.
    pub fn get_ref(&self) -> &S {
        &self.stream
    }

    /// The connection underneath.
    pub fn get_mut(&mut self) -> &mut S {
        &mut self.stream
    }
}

impl<S: Read + Write> BlockingStream<S> {
    fn tls(&mut self) -> rustls::Stream<'_, ClientConnection, S> {
        rustls::Stream::new(&mut self.connection, &mut self.stream)
    }

    /// Tells the server that nothing more will be sent.
    pub fn shutdown(&mut self) -> io::Result<()> {
        self.connection.send_close_notify();
        self.flush()
    }
}

impl<S: Read + Write> Read for BlockingStream<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.tls().read(buf).map_err(TlsError::told)
    }
}

impl<S: Read + Write> Write for BlockingStream<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tls().write(buf).map_err(TlsError::told)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tls().flush().map_err(TlsError::told)
    }
}
