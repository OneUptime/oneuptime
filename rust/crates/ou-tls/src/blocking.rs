//! Connections over a stream that is read and written in place, for the libraries that make
//! their own: reqwest, sqlx, fred and tiberius reach them through this workspace's `native-tls`.

use crate::check::Judge;
use crate::error::TlsError;
use crate::stream::Session;
use crate::wire::Wire;
use openssl::ssl::{
    ErrorCode, HandshakeError, MidHandshakeSslStream, ShutdownResult, Ssl, SslStream,
};
use std::fmt;
use std::io::{self, Read, Write};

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
    stream: MidHandshakeSslStream<Wire<S>>,
    judge: Judge,
}

impl<S: fmt::Debug> fmt::Debug for Handshake<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Handshake").field(self.get_ref()).finish()
    }
}

impl<S: Read + Write> Handshake<S> {
    pub(crate) fn start(
        ssl: Ssl,
        stream: S,
        judge: Judge,
    ) -> Result<BlockingStream<S>, Unfinished<S>> {
        Self::after(ssl.connect(Wire::new(stream)), judge)
    }

    /// Takes the handshake up where it stopped.
    pub fn go_on(self) -> Result<BlockingStream<S>, Unfinished<S>> {
        Self::after(self.stream.handshake(), self.judge)
    }

    fn after(
        step: Result<SslStream<Wire<S>>, HandshakeError<Wire<S>>>,
        judge: Judge,
    ) -> Result<BlockingStream<S>, Unfinished<S>> {
        let failed = |error: TlsError| Unfinished::Failed(error.into());
        match step {
            Ok(stream) => {
                let problem = judge.done(stream.ssl()).map_err(failed)?;
                Ok(BlockingStream { stream, problem })
            }
            Err(HandshakeError::WouldBlock(stream)) => {
                Err(Unfinished::Waiting(Handshake { stream, judge }))
            }
            Err(HandshakeError::SetupFailure(errors)) => Err(failed(TlsError::of_setup(&errors))),
            Err(HandshakeError::Failure(stream)) => {
                let stop = judge.stopped(stream.ssl());
                Err(Unfinished::Failed(stop.because(stream.into_error())))
            }
        }
    }
}

impl<S> Handshake<S> {
    /// The connection underneath.
    pub fn get_ref(&self) -> &S {
        &self.stream.get_ref().stream
    }

    /// The connection underneath.
    pub fn get_mut(&mut self) -> &mut S {
        &mut self.stream.get_mut().stream
    }
}

/// A TLS connection over a stream that is read and written in place.
#[derive(Debug)]
pub struct BlockingStream<S> {
    stream: SslStream<Wire<S>>,
    problem: Option<TlsError>,
}

impl<S> BlockingStream<S> {
    /// What the two sides agreed on, and what the server showed.
    pub fn session(&self) -> Session<'_> {
        Session::of(self.stream.ssl())
    }

    /// As [`crate::TlsStream::problem`].
    pub fn problem(&self) -> Option<&TlsError> {
        self.problem.as_ref()
    }

    /// The connection underneath.
    pub fn get_ref(&self) -> &S {
        &self.stream.get_ref().stream
    }

    /// The connection underneath.
    pub fn get_mut(&mut self) -> &mut S {
        &mut self.stream.get_mut().stream
    }

    /// How many decrypted bytes wait to be read.
    pub fn buffered(&self) -> usize {
        self.stream.ssl().pending()
    }
}

impl<S: Read + Write> BlockingStream<S> {
    /// Tells the server that nothing more will be sent.
    pub fn shutdown(&mut self) -> io::Result<()> {
        self.told(|stream| match stream.shutdown() {
            Ok(ShutdownResult::Sent | ShutdownResult::Received) => Ok(()),
            Err(error) if error.code() == ErrorCode::ZERO_RETURN => Ok(()),
            Err(error) => Err(error.into_io_error().unwrap_or_else(io::Error::other)),
        })
    }

    /// What comes of `write`, or why the server gets nothing any more.
    fn told<T>(
        &mut self,
        write: impl FnOnce(&mut SslStream<Wire<S>>) -> io::Result<T>,
    ) -> io::Result<T> {
        if !self.stream.get_ref().is_cut() {
            let written = write(&mut self.stream);
            if !self.stream.get_ref().is_cut() {
                return written.map_err(|error| self.stream.get_mut().ending(error));
            }
        }
        let last = self.stream.ssl_peek(&mut [0]).err();
        if (last.as_ref()).is_some_and(|last| last.code() == ErrorCode::WANT_READ) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Err(self.stream.get_mut().why(last))
    }
}

impl<S: Read + Write> Read for BlockingStream<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.stream.read(buf);
        read.map_err(|error| self.stream.get_mut().ending(error))
    }
}

impl<S: Read + Write> Write for BlockingStream<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.told(|stream| stream.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.told(|stream| stream.flush())
    }
}
