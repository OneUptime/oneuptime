//! A server that comes later than who asks for it.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

/// How many connections wait at most until they are taken.
const IN_LINE: u32 = 1024;

/// A port of 127.0.0.1 at which nobody answers until [`LateServer::arrives`]: every connection to
/// it is refused, and no other program can have it.
#[derive(Debug)]
pub struct LateServer {
    socket: TcpSocket,
    port: u16,
}

impl LateServer {
    /// Takes a free port, and leaves it closed.
    pub fn new() -> io::Result<Self> {
        let socket = TcpSocket::new_v4()?;
        socket.bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
        let port = socket.local_addr()?.port();
        Ok(Self { socket, port })
    }

    /// Its port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Opens the port: who connects to it is passed on to the server at `address`, a host and a
    /// port, until the test ends.
    pub fn arrives(self, address: String) -> io::Result<()> {
        let listener = self.socket.listen(IN_LINE)?;
        tokio::spawn(pass_on(listener, address));
        Ok(())
    }
}

async fn pass_on(listener: TcpListener, address: String) {
    while let Ok((mut client, _)) = listener.accept().await {
        let address = address.clone();
        tokio::spawn(async move {
            if let Ok(mut server) = TcpStream::connect(address).await {
                let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn it_refuses_until_it_arrives() -> io::Result<()> {
        let real = TcpListener::bind("127.0.0.1:0").await?;
        let address = real.local_addr()?.to_string();
        let late = LateServer::new()?;
        let port = late.port();
        let refused = TcpStream::connect(("127.0.0.1", port)).await;
        assert!(refused.is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused));

        late.arrives(address)?;
        let mut client = TcpStream::connect(("127.0.0.1", port)).await?;
        client.write_all(b"Hello").await?;
        let (mut taken, _) = real.accept().await?;
        let mut said = [0; 5];
        taken.read_exact(&mut said).await?;
        assert_eq!(&said, b"Hello");
        Ok(())
    }
}
