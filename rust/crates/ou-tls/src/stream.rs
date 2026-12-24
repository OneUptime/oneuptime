//! A connection that stands.

use crate::error::TlsError;
use openssl::ssl::{SslRef, SslVersion};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// A TLS connection to a server whose certificate was checked as its [`crate::Connector`] says.
#[derive(Debug)]
pub struct TlsStream<S> {
    inner: tokio_openssl::SslStream<S>,
    problem: Option<TlsError>,
}

impl<S> TlsStream<S> {
    pub(crate) fn new(inner: tokio_openssl::SslStream<S>, problem: Option<TlsError>) -> Self {
        Self { inner, problem }
    }

    /// What the two sides agreed on, and what the server showed.
    pub fn session(&self) -> Session<'_> {
        Session::of(self.inner.ssl())
    }

    /// What [`crate::Check::Required`] would have refused the server for, on a connection made
    /// with [`crate::Check::Skipped`].
    pub fn problem(&self) -> Option<&TlsError> {
        self.problem.as_ref()
    }

    /// The connection underneath.
    pub fn get_ref(&self) -> &S {
        self.inner.get_ref()
    }

    /// The connection underneath.
    pub fn get_mut(&mut self) -> &mut S {
        self.inner.get_mut()
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for TlsStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner)
            .poll_read(cx, buf)
            .map_err(TlsError::of_connection)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for TlsStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner)
            .poll_write(cx, buf)
            .map_err(TlsError::of_connection)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner)
            .poll_flush(cx)
            .map_err(TlsError::of_connection)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner)
            .poll_shutdown(cx)
            .map_err(TlsError::of_connection)
    }
}

/// What the two sides of a connection agreed on, and what the server showed.
#[derive(Debug, Clone, Copy)]
pub struct Session<'a>(&'a SslRef);

impl<'a> Session<'a> {
    pub(crate) fn of(ssl: &'a SslRef) -> Self {
        Self(ssl)
    }

    /// The version of TLS, as Node's `getProtocol` names it (`TLSv1.3`).
    pub fn protocol(self) -> &'static str {
        self.0.version_str()
    }

    /// The cipher, in OpenSSL's words (`ECDHE-RSA-AES256-SHA384`).
    pub fn cipher(self) -> Option<&'static str> {
        self.0.current_cipher().map(|cipher| cipher.name())
    }

    /// The protocol the server chose of those offered (ALPN).
    pub fn alpn(self) -> Option<&'a [u8]> {
        self.0.selected_alpn_protocol()
    }

    /// Whether the key exchange holds against a quantum computer as well (`X25519MLKEM768`, and
    /// any other with ML-KEM). OpenSSL keeps the server's key of every other kind, and none here.
    pub fn is_post_quantum(self) -> bool {
        self.0.version2() == Some(SslVersion::TLS1_3) && self.0.peer_tmp_key().is_err()
    }

    /// The OCSP response the server sent with its certificate, if it was asked for one and has
    /// one. Nothing has checked it.
    pub fn ocsp_response(self) -> Option<Vec<u8>> {
        // A copy: OpenSSL writes the response anew for each who asks, and frees the last one.
        let response = self.0.ocsp_status()?.to_vec();
        (!response.is_empty()).then_some(response)
    }

    /// The certificates the server sent, its own first, each as DER.
    pub fn certificates(self) -> Vec<Vec<u8>> {
        self.0
            .peer_cert_chain()
            .into_iter()
            .flatten()
            .filter_map(|certificate| certificate.to_der().ok())
            .collect()
    }
}
