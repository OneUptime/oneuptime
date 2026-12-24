//! A company's own MQTT broker, for tests: it takes what is published to it over a socket, TLS or
//! a WebSocket. It reads the packets by itself, not with the code that writes them.

use std::io::{self, Cursor};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt as _, StreamExt as _};
use parking_lot::Mutex;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

/// What a broker does when it is asked for MQTT 5.0. All of them speak 3.1.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskedForFive {
    SpeaksIt,
    /// It says that it does not know the version, as 5.0 has a code for.
    SaysNo,
    /// It says so with 3.1.1's code.
    SaysNoInTheOldWay,
    /// It closes the connection.
    HangsUp,
    /// It does not look at the version, and speaks 3.1.1.
    TakesItForTheOlder,
}

/// What was published to a broker, as it came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    /// 4 for MQTT 3.1.1, 5 for MQTT 5.0.
    pub version: u8,
    pub topic: String,
    pub qos: u8,
    pub is_retained: bool,
    pub content_type: Option<String>,
    pub user_properties: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Published {
    /// The value of a user property.
    pub fn user_property(&self, name: &str) -> Option<&str> {
        let mut found = self.user_properties.iter().filter(|(key, _)| key == name);
        found.next().map(|(_, value)| value.as_str())
    }

    /// The check that OneUptime's template of a pager app for Android makes with the channel's
    /// secret before it shows a page (`SignatureVerifier.kt`).
    pub fn is_signed_with(&self, secret: &str) -> bool {
        self.user_property("X-OneUptime-Signature")
            .and_then(|signature| signature.strip_prefix("sha256="))
            .and_then(|signature| hex::decode(signature).ok())
            .is_some_and(|signature| {
                signature == ou_crypto::hmac_sha256_bytes(secret.as_bytes(), &self.body)
            })
    }
}

/// A user name and a password.
type SignIn = (String, String);

#[derive(Debug, Clone)]
struct House {
    asked_for_five: AskedForFive,
    /// Whom alone it lets in; everybody without one.
    lets_in: Option<SignIn>,
    taken: Arc<Mutex<Vec<Published>>>,
}

/// A broker at an address of this machine, until it is dropped.
#[derive(Debug)]
pub struct Broker {
    pub address: SocketAddr,
    taken: Arc<Mutex<Vec<Published>>>,
    server: JoinHandle<()>,
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Broker {
    pub async fn start(asked_for_five: AskedForFive) -> io::Result<Self> {
        Self::open(asked_for_five, None, None).await
    }

    /// One that lets in only who signs in so.
    pub async fn letting_in(username: &str, password: &str) -> io::Result<Self> {
        let lets_in = Some((username.to_owned(), password.to_owned()));
        Self::open(AskedForFive::SpeaksIt, lets_in, None).await
    }

    /// One behind TLS, at `mqtts://` and `wss://`.
    pub async fn behind_tls(tls: TlsAcceptor) -> io::Result<Self> {
        Self::open(AskedForFive::SpeaksIt, None, Some(tls)).await
    }

    async fn open(
        asked_for_five: AskedForFive,
        lets_in: Option<SignIn>,
        tls: Option<TlsAcceptor>,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let taken = Arc::new(Mutex::new(Vec::new()));
        let house = House {
            asked_for_five,
            lets_in,
            taken: Arc::clone(&taken),
        };
        let server = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(house.clone().meet(socket, tls.clone()));
            }
        });
        Ok(Self {
            address,
            taken,
            server,
        })
    }

    /// What was published to it, once `count` came, or whatever came within five seconds.
    pub async fn published(&self, count: usize) -> Vec<Published> {
        for _ in 0..500 {
            if self.taken.lock().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.taken.lock().clone()
    }
}

impl House {
    /// Serves one connection until it ends. How it ends is seen by the other side.
    async fn meet(self, socket: TcpStream, tls: Option<TlsAcceptor>) {
        let _ = match tls {
            Some(tls) => match tls.accept(socket).await {
                Ok(socket) => self.serve(socket).await,
                Err(error) => Err(error),
            },
            None => self.serve(socket).await,
        };
    }

    async fn serve<S>(self, mut socket: S) -> io::Result<()>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin,
    {
        // A WebSocket is asked for with "GET", and MQTT begins with a CONNECT.
        let mut first = [0];
        socket.read_exact(&mut first).await?;
        let (read, write) = tokio::io::split(socket);
        let socket = tokio::io::join(Cursor::new(first).chain(read), write);
        if first == *b"G" {
            self.serve_web_socket(socket).await
        } else {
            self.converse(socket).await
        }
    }

    /// The packets of a WebSocket's binary messages. An answer goes out in messages of one byte
    /// each: MQTT's packets may begin and end anywhere in them.
    async fn serve_web_socket<S>(self, socket: S) -> io::Result<()>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin,
    {
        #[allow(clippy::result_large_err, reason = "the library asks for this error")]
        let speaks_mqtt = |request: &Request, mut response: Response| {
            let asked = request.headers().get("Sec-WebSocket-Protocol");
            if asked.is_none_or(|asked| asked != "mqtt") {
                return Err(ErrorResponse::new(None));
            }
            let headers = response.headers_mut();
            headers.insert("Sec-WebSocket-Protocol", HeaderValue::from_static("mqtt"));
            Ok(response)
        };
        let accepted = accept_hdr_async(socket, speaks_mqtt).await;
        let mut web_socket = accepted.map_err(io::Error::other)?;
        let (mut near, far) = tokio::io::duplex(65_536);
        let conversation = tokio::spawn(self.converse(far));
        let mut said = [0; 1];
        loop {
            tokio::select! {
                message = web_socket.next() => match message {
                    Some(Ok(Message::Binary(bytes))) => near.write_all(&bytes).await?,
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                    Some(Ok(_)) => {}
                },
                read = near.read(&mut said) => {
                    if read? == 0 {
                        break;
                    }
                    let message = Message::Binary(said.to_vec().into());
                    web_socket.send(message).await.map_err(io::Error::other)?;
                }
            }
        }
        drop(near);
        conversation.await.map_err(io::Error::other)?
    }

    async fn converse<S>(self, mut socket: S) -> io::Result<()>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin,
    {
        let (_, connect) = read_packet(&mut socket).await?;
        let mut connect = Said(&connect);
        connect.text()?;
        let mut version = connect.byte()?;
        let flags = connect.byte()?;
        connect.take(2)?;
        if version == 5 {
            match self.asked_for_five {
                AskedForFive::SpeaksIt | AskedForFive::TakesItForTheOlder => {}
                AskedForFive::SaysNo => return socket.write_all(&[0x20, 3, 0, 0x84, 0]).await,
                AskedForFive::SaysNoInTheOldWay => {
                    return socket.write_all(&[0x20, 2, 0, 0x01]).await
                }
                AskedForFive::HangsUp => return Ok(()),
            }
            connect.properties()?;
        }
        if self.asked_for_five == AskedForFive::TakesItForTheOlder {
            version = 4;
        }
        connect.text()?;
        let mut signs_in_with = |flag: u8| match flags & flag {
            0 => Ok(String::new()),
            _ => connect.text(),
        };
        let sign_in = (signs_in_with(0x80)?, signs_in_with(0x40)?);
        if self.lets_in.is_some_and(|only| only != sign_in) {
            let refusal: &[u8] = match version {
                5 => &[0x20, 3, 0, 0x86, 0],
                _ => &[0x20, 2, 0, 4],
            };
            return socket.write_all(refusal).await;
        }
        let welcome: &[u8] = match version {
            5 => &[0x20, 3, 0, 0, 0],
            _ => &[0x20, 2, 0, 0],
        };
        socket.write_all(welcome).await?;

        let (first, publish) = read_packet(&mut socket).await?;
        let mut publish = Said(&publish);
        let mut published = Published {
            version,
            topic: publish.text()?,
            qos: (first >> 1) & 3,
            is_retained: first & 1 == 1,
            content_type: None,
            user_properties: Vec::new(),
            body: Vec::new(),
        };
        let id = match published.qos {
            0 => Vec::new(),
            _ => publish.take(2)?.to_vec(),
        };
        if version == 5 {
            (published.content_type, published.user_properties) = publish.properties()?;
        }
        published.body = publish.0.to_vec();
        if published.qos == 2 {
            socket
                .write_all(&[&[0x50, 2], id.as_slice()].concat())
                .await?;
            read_packet(&mut socket).await?;
        }
        let answer = match published.qos {
            0 => None,
            1 => Some(0x40),
            _ => Some(0x70),
        };
        self.taken.lock().push(published);
        if let Some(answer) = answer {
            socket
                .write_all(&[&[answer, 2], id.as_slice()].concat())
                .await?;
        }
        // The publisher says goodbye.
        read_packet(&mut socket).await.map(|_| ())
    }
}

async fn read_packet<S: AsyncRead + Unpin>(socket: &mut S) -> io::Result<(u8, Vec<u8>)> {
    let first = socket.read_u8().await?;
    let mut length = 0;
    for place in 0..4 {
        let byte = socket.read_u8().await?;
        length |= usize::from(byte & 0x7f) << (7 * place);
        if byte & 0x80 == 0 {
            break;
        }
    }
    let mut body = vec![0; length];
    socket.read_exact(&mut body).await?;
    Ok((first, body))
}

/// The content type and the user properties of a packet, the only ones a page has.
type Properties = (Option<String>, Vec<(String, String)>);

/// What is left to read of a packet.
struct Said<'a>(&'a [u8]);

impl<'a> Said<'a> {
    fn take(&mut self, length: usize) -> io::Result<&'a [u8]> {
        let (taken, rest) = self
            .0
            .split_at_checked(length)
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        self.0 = rest;
        Ok(taken)
    }

    fn byte(&mut self) -> io::Result<u8> {
        self.take(1).map(|byte| byte.iter().copied().sum())
    }

    fn text(&mut self) -> io::Result<String> {
        let length = usize::from(self.byte()?) << 8 | usize::from(self.byte()?);
        String::from_utf8(self.take(length)?.to_vec()).map_err(io::Error::other)
    }

    fn properties(&mut self) -> io::Result<Properties> {
        let length = usize::from(self.byte()?);
        let length = match length {
            0..=0x7f => length,
            _ => (length & 0x7f) | usize::from(self.byte()?) << 7,
        };
        let mut properties = Said(self.take(length)?);
        let (mut content_type, mut of_the_user) = (None, Vec::new());
        while !properties.0.is_empty() {
            match properties.byte()? {
                0x03 => content_type = Some(properties.text()?),
                0x26 => of_the_user.push((properties.text()?, properties.text()?)),
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        Ok((content_type, of_the_user))
    }
}
