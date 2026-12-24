//! A client's connection without TLS. It may be one to the outbound proxy.

use hyper::rt::{Read, ReadBuf, ReadBufCursor, Write};
use hyper_util::client::legacy::connect::{Connected, Connection};
use ou_connect::Tunnel;
use std::io::{self, IoSlice};
use std::pin::Pin;
use std::task::{ready, Context, Poll};

/// `stream`, and what a proxy answers on it. With TLS, `native_tls::TlsStream` looks at that.
#[derive(Debug)]
pub struct Plain<T> {
    stream: T,
    tunnel: Tunnel,
}

impl<T> From<T> for Plain<T> {
    fn from(stream: T) -> Self {
        Self {
            stream,
            tunnel: Tunnel::default(),
        }
    }
}

impl<T: Read + Unpin> Read for Plain<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        let Self { stream, tunnel } = self.get_mut();
        if !tunnel.is_asked() {
            return Pin::new(stream).poll_read(cx, buf);
        }
        let mut read = [0; 1024];
        let room = read.len().min(buf.remaining());
        let mut read = ReadBuf::new(&mut read[..room]);
        ready!(Pin::new(stream).poll_read(cx, read.unfilled()))?;
        tunnel.received(read.filled())?;
        buf.put_slice(read.filled());
        Poll::Ready(Ok(()))
    }
}

impl<T: Write + Unpin> Write for Plain<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let Self { stream, tunnel } = self.get_mut();
        tunnel.sending(buf);
        Pin::new(stream).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let Self { stream, tunnel } = self.get_mut();
        bufs.iter().for_each(|buf| tunnel.sending(buf));
        Pin::new(stream).poll_write_vectored(cx, bufs)
    }
}

impl<T: Connection> Connection for Plain<T> {
    fn connected(&self) -> Connected {
        self.stream.connected()
    }
}
