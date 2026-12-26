//! A PostgreSQL and a MySQL that let nobody in, and say whether they were asked over TLS
//! ([`TlsDatabase::REFUSAL`]) or without it ([`TlsDatabase::REFUSAL_WITHOUT_TLS`]). A driver
//! hears of that only once it has taken their certificate, and says why otherwise.

use std::net::SocketAddr;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;

/// What a MySQL 8.0.18 that has TLS says first.
const MYSQL_GREETING: &[u8] = b"\n8.0.18\x00\x19\x00\x00\x00\x114aB0c\x06g\x00\xff\xff\xff\x02\x00\xff\xc7\x15\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00tL\x03s\x0f[4\rl4. \x00caching_sha2_password\x00";
/// Where the greeting says that the server has TLS: a byte, and the bit of it.
const MYSQL_HAS_TLS: (usize, u8) = (22, 0x08);
/// What a client that asks for TLS sends: PostgreSQL's number for it, and the length of MySQL's
/// packet, shorter than any login.
const POSTGRES_ASKS_FOR_TLS: [u8; 4] = [0x04, 0xd2, 0x16, 0x2f];
const MYSQL_ASKS_FOR_TLS: usize = 32;

/// The protocol a [`TlsDatabase`] speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseProtocol {
    /// PostgreSQL's, which Redshift speaks too.
    Postgres,
    /// MySQL's.
    MySql,
}

/// The TLS a [`TlsDatabase`] has.
#[derive(Clone)]
enum Tls {
    None,
    /// It hangs up on whoever begins a handshake.
    Broken,
    Works(TlsAcceptor),
}

/// A database that runs until it is dropped.
#[derive(Debug)]
pub struct TlsDatabase {
    address: SocketAddr,
    accepting: JoinHandle<()>,
}

impl TlsDatabase {
    /// What it answers every login over TLS with.
    pub const REFUSAL: &'static str = "this database lets nobody in over TLS";
    /// What it answers every other login with.
    pub const REFUSAL_WITHOUT_TLS: &'static str = "this database lets nobody in without TLS";

    /// Starts one that shows the certificate of `tls`.
    pub async fn start(protocol: DatabaseProtocol, tls: ServerConfig) -> std::io::Result<Self> {
        Self::listen(protocol, Tls::Works(TlsAcceptor::from(Arc::new(tls)))).await
    }

    /// Starts one that has no TLS.
    pub async fn without_tls(protocol: DatabaseProtocol) -> std::io::Result<Self> {
        Self::listen(protocol, Tls::None).await
    }

    /// Starts one that offers TLS and cannot do it.
    pub async fn with_broken_tls(protocol: DatabaseProtocol) -> std::io::Result<Self> {
        Self::listen(protocol, Tls::Broken).await
    }

    async fn listen(protocol: DatabaseProtocol, tls: Tls) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let accepting = tokio::spawn(async move {
            // Ended with this task, and the connections with them.
            let mut clients = JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                let tls = tls.clone();
                clients.spawn(async move {
                    match protocol {
                        DatabaseProtocol::Postgres => refuse_as_postgres(stream, tls).await,
                        DatabaseProtocol::MySql => refuse_as_mysql(stream, tls).await,
                    }
                });
            }
        });
        Ok(Self { address, accepting })
    }

    /// Its port on 127.0.0.1.
    pub fn port(&self) -> u16 {
        self.address.port()
    }
}

impl Drop for TlsDatabase {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

async fn refuse_as_postgres(mut stream: TcpStream, tls: Tls) -> std::io::Result<()> {
    if read_postgres_message(&mut stream).await? == POSTGRES_ASKS_FOR_TLS {
        match tls {
            Tls::None => stream.write_all(b"N").await?,
            Tls::Broken => return stream.write_all(b"S").await,
            Tls::Works(acceptor) => {
                stream.write_all(b"S").await?;
                let mut stream = acceptor.accept(stream).await?;
                read_postgres_message(&mut stream).await?;
                return refuse_postgres_login(stream, TlsDatabase::REFUSAL).await;
            }
        }
        read_postgres_message(&mut stream).await?;
    }
    refuse_postgres_login(stream, TlsDatabase::REFUSAL_WITHOUT_TLS).await
}

/// The first message of a connection, without its length.
async fn read_postgres_message(stream: &mut (impl AsyncRead + Unpin)) -> std::io::Result<Vec<u8>> {
    let length = stream.read_u32().await? as usize;
    let mut message = vec![0; length.saturating_sub(4)];
    stream.read_exact(&mut message).await?;
    Ok(message)
}

async fn refuse_postgres_login(
    mut stream: impl AsyncWrite + Unpin,
    refusal: &str,
) -> std::io::Result<()> {
    let mut fields = Vec::new();
    for (kind, value) in [(b'S', "FATAL"), (b'C', "28000"), (b'M', refusal)] {
        fields.push(kind);
        fields.extend_from_slice(value.as_bytes());
        fields.push(0);
    }
    fields.push(0);
    stream.write_u8(b'E').await?;
    stream.write_u32(fields.len() as u32 + 4).await?;
    stream.write_all(&fields).await?;
    stream.shutdown().await
}

async fn refuse_as_mysql(mut stream: TcpStream, tls: Tls) -> std::io::Result<()> {
    let mut greeting = MYSQL_GREETING.to_vec();
    if matches!(tls, Tls::None) {
        let (byte, bit) = MYSQL_HAS_TLS;
        greeting[byte] &= !bit;
    }
    write_mysql_packet(&mut stream, 0, &greeting).await?;
    let (number, length) = read_mysql_packet(&mut stream).await?;
    if length != MYSQL_ASKS_FOR_TLS {
        return refuse_mysql_login(stream, number, TlsDatabase::REFUSAL_WITHOUT_TLS).await;
    }
    let Tls::Works(acceptor) = tls else {
        return Ok(());
    };
    let mut stream = acceptor.accept(stream).await?;
    let (number, _) = read_mysql_packet(&mut stream).await?;
    refuse_mysql_login(stream, number, TlsDatabase::REFUSAL).await
}

/// The number and the length of the next packet.
async fn read_mysql_packet(stream: &mut (impl AsyncRead + Unpin)) -> std::io::Result<(u8, usize)> {
    let mut header = [0; 4];
    stream.read_exact(&mut header).await?;
    let [low, middle, high, number] = header;
    let length = u32::from_le_bytes([low, middle, high, 0]) as usize;
    stream.read_exact(&mut vec![0; length]).await?;
    Ok((number, length))
}

async fn refuse_mysql_login(
    mut stream: impl AsyncWrite + Unpin,
    number: u8,
    refusal: &str,
) -> std::io::Result<()> {
    let mut answer = vec![0xff];
    answer.extend_from_slice(&1045_u16.to_le_bytes());
    answer.extend_from_slice(b"#28000");
    answer.extend_from_slice(refusal.as_bytes());
    write_mysql_packet(&mut stream, number.wrapping_add(1), &answer).await?;
    stream.shutdown().await
}

pub(crate) async fn write_mysql_packet<S: AsyncWrite + Unpin>(
    stream: &mut S,
    number: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut packet = (payload.len() as u32).to_le_bytes()[..3].to_vec();
    packet.push(number);
    packet.extend_from_slice(payload);
    stream.write_all(&packet).await?;
    stream.flush().await
}
