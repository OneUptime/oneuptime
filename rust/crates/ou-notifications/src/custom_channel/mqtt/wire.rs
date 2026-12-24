//! An open connection to a broker: a socket, plain or TLS, or a WebSocket whose binary messages
//! carry the packets.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use futures::future::select_ok;
use futures::{SinkExt as _, StreamExt as _};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::ClientRequestBuilder;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{client_async, WebSocketStream};

use super::packets::{self, Packet, DISCONNECT_PACKET};

/// How long one address of a broker is waited for before the next is tried beside it.
const HEAD_START: Duration = Duration::from_millis(250);

/// A socket, plain or TLS.
pub(super) trait Socket: AsyncRead + AsyncWrite + Send + Unpin {}

impl<S: AsyncRead + AsyncWrite + Send + Unpin> Socket for S {}

enum Link {
    Socket(Box<dyn Socket>),
    WebSocket(Box<WebSocketStream<Box<dyn Socket>>>),
}

pub(super) struct Wire {
    link: Link,
    /// What came and is no whole packet yet.
    read: Vec<u8>,
}

/// A connection to the first of the broker's addresses that takes one.
pub(super) async fn dial(ips: &[IpAddr], port: u16) -> io::Result<TcpStream> {
    let dials = ips.iter().zip(0..).map(|(ip, place)| {
        let address = SocketAddr::new(*ip, port);
        Box::pin(async move {
            tokio::time::sleep(HEAD_START * place).await;
            TcpStream::connect(address).await
        })
    });
    let (socket, _) = select_ok(dials).await?;
    Ok(socket)
}

impl Wire {
    pub(super) fn over(socket: Box<dyn Socket>) -> Self {
        Self {
            link: Link::Socket(socket),
            read: Vec::new(),
        }
    }

    /// MQTT over a WebSocket at `address`, a `ws://` or `wss://` one without a user or a password.
    pub(super) async fn over_web_socket(
        socket: Box<dyn Socket>,
        address: &str,
    ) -> io::Result<Self> {
        let address = address.parse().map_err(no_mqtt)?;
        let request = ClientRequestBuilder::new(address).with_sub_protocol("mqtt");
        let (socket, _) = client_async(request, socket).await.map_err(of_web_socket)?;
        Ok(Self {
            link: Link::WebSocket(Box::new(socket)),
            read: Vec::new(),
        })
    }

    pub(super) async fn send(&mut self, packet: Vec<u8>) -> io::Result<()> {
        match &mut self.link {
            Link::Socket(socket) => {
                socket.write_all(&packet).await?;
                socket.flush().await
            }
            Link::WebSocket(socket) => socket
                .send(Message::Binary(packet.into()))
                .await
                .map_err(of_web_socket),
        }
    }

    /// The broker's next packet.
    pub(super) async fn next(&mut self) -> io::Result<Packet> {
        loop {
            if let Some(packet) = packets::take(&mut self.read).map_err(no_mqtt)? {
                return Ok(packet);
            }
            match &mut self.link {
                Link::Socket(socket) => {
                    if socket.read_buf(&mut self.read).await? == 0 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                }
                Link::WebSocket(socket) => match socket.next().await {
                    Some(Ok(Message::Binary(bytes))) => self.read.extend_from_slice(&bytes),
                    // A ping is answered by the library, and MQTT says nothing in text.
                    Some(Ok(message)) if !message.is_close() => {}
                    Some(Err(error)) => return Err(of_web_socket(error)),
                    Some(Ok(_)) | None => return Err(io::ErrorKind::UnexpectedEof.into()),
                },
            }
        }
    }

    /// Says goodbye. It fails when the connection ended before all that was sent was out.
    pub(super) async fn close(mut self) -> io::Result<()> {
        self.send(DISCONNECT_PACKET.to_vec()).await?;
        // The broker may end the connection at the same moment.
        let _ = match &mut self.link {
            Link::Socket(socket) => socket.shutdown().await,
            Link::WebSocket(socket) => socket.close(None).await.map_err(of_web_socket),
        };
        Ok(())
    }
}

fn of_web_socket(error: tungstenite::Error) -> io::Error {
    match error {
        tungstenite::Error::Io(error) => error,
        tungstenite::Error::ConnectionClosed
        | tungstenite::Error::AlreadyClosed
        | tungstenite::Error::Protocol(
            ProtocolError::HandshakeIncomplete | ProtocolError::ResetWithoutClosingHandshake,
        ) => io::ErrorKind::UnexpectedEof.into(),
        // It is no WebSocket, or not at this address.
        other => no_mqtt(other),
    }
}

/// What came is not what a broker says.
fn no_mqtt(why: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}
