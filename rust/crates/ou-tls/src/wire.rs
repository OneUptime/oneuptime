//! The connection under TLS.

use crate::error::TlsError;
use openssl::ssl::Error as SslError;
use std::io::{self, ErrorKind, Read, Write};
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The connection under TLS, which keeps a write to a server that has hung up from OpenSSL.
/// OpenSSL reads nothing more after a write that failed, and what the server said last, why it
/// hung up as a rule, may still wait to be read.
#[derive(Debug)]
pub(crate) struct Wire<S> {
    pub(crate) stream: S,
    unsent: Option<io::Error>,
    ended: Option<TlsError>,
}

impl<S> Wire<S> {
    pub(crate) fn new(stream: S) -> Self {
        Self {
            stream,
            unsent: None,
            ended: None,
        }
    }

    /// Whether a write found that the server has hung up, and nobody was told.
    pub(crate) fn is_cut(&self) -> bool {
        self.unsent.is_some()
    }

    /// Why the server has hung up: what it said `last`, if anything, or else what the write
    /// came to.
    pub(crate) fn why(&mut self, last: Option<SslError>) -> io::Error {
        let unsent = self.unsent.take();
        let said = last.filter(|last| last.ssl_error().is_some());
        let error = said.map(io::Error::other).or(unsent);
        self.ending(error.unwrap_or_else(|| ErrorKind::BrokenPipe.into()))
    }

    /// `error` of the connection, with the server's reason if it gave one. OpenSSL says once why
    /// a connection ended. Whoever goes on after that is told the same.
    pub(crate) fn ending(&mut self, error: io::Error) -> io::Error {
        if error.kind() == ErrorKind::WouldBlock {
            return error;
        }
        let told = TlsError::of_connection(error);
        match (&self.ended, TlsError::of(&told)) {
            (Some(ended), Some(reason)) if reason.is_silent() => ended.clone().into(),
            (Some(_), _) => told,
            (None, reason) => {
                let words = || TlsError::other(told.to_string());
                self.ended = Some(reason.cloned().unwrap_or_else(words));
                told
            }
        }
    }

    /// Whether `error` says that the server has hung up, and is kept for whoever writes.
    fn keeps(&mut self, error: io::Error) -> io::Result<()> {
        match error.kind() {
            ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => {
                self.unsent = Some(error);
                Ok(())
            }
            _ => Err(error),
        }
    }
}

impl<S: Read> Read for Wire<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }
}

impl<S: Write> Write for Wire<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.stream.write(buf);
        written.or_else(|error| self.keeps(error).map(|()| buf.len()))
    }

    fn flush(&mut self) -> io::Result<()> {
        let flushed = self.stream.flush();
        flushed.or_else(|error| self.keeps(error))
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Wire<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Wire<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.stream).poll_write(cx, buf);
        written.map(|written| written.or_else(|error| self.keeps(error).map(|()| buf.len())))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let flushed = Pin::new(&mut self.stream).poll_flush(cx);
        flushed.map(|flushed| flushed.or_else(|error| self.keeps(error)))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
