//! A listener that cannot take a connection yet.

use socket2::{Domain, Socket, Type};
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use tokio::net::TcpListener;

/// How many connections wait at most until they are taken.
const IN_LINE: i32 = 16;

/// A port of 127.0.0.1 whose [`TcpListener`] fails to accept a connection until
/// [`FailingListener::recovers`], as one does while its program has too many files open.
#[derive(Debug)]
pub struct FailingListener {
    socket: Socket,
    address: SocketAddr,
}

impl FailingListener {
    /// It, and the listener, for what is to go on after such a failure.
    pub fn new() -> io::Result<(Self, TcpListener)> {
        // No connection is taken from a socket that does not listen.
        let socket = Socket::new(Domain::IPV4, Type::STREAM, None)?;
        socket.bind(&SocketAddr::from((Ipv4Addr::LOCALHOST, 0)).into())?;
        socket.set_nonblocking(true)?;
        let address = socket.local_addr()?.as_socket();
        let address = address.ok_or_else(|| io::Error::other("a socket without an address"))?;
        let listener = TcpListener::from_std(socket.try_clone()?.into())?;
        Ok((Self { socket, address }, listener))
    }

    /// Where the listener is reached once it recovered.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// From now on the listener takes connections.
    pub fn recovers(&self) -> io::Result<()> {
        self.socket.listen(IN_LINE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpStream;

    #[tokio::test]
    async fn it_fails_until_it_recovers() -> io::Result<()> {
        let (failing, listener) = FailingListener::new()?;
        assert!(listener.accept().await.is_err());
        assert!(listener.accept().await.is_err());

        failing.recovers()?;
        let client = TcpStream::connect(failing.address()).await?;
        let (_, peer) = listener.accept().await?;
        assert_eq!(peer, client.local_addr()?);
        Ok(())
    }
}
