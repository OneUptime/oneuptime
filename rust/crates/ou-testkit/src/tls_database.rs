//! A PostgreSQL and a MySQL that speak TLS and let nobody in. A driver hears of the refusal
//! ([`TlsDatabase::REFUSAL`]) only once it has taken their certificate, and says why otherwise.

use std::net::SocketAddr;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;

/// What a MySQL 8.0.18 that has TLS says first.
const MYSQL_GREETING: &[u8] = b"\n8.0.18\x00\x19\x00\x00\x00\x114aB0c\x06g\x00\xff\xff\xff\x02\x00\xff\xc7\x15\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00tL\x03s\x0f[4\rl4. \x00caching_sha2_password\x00";

/// The protocol a [`TlsDatabase`] speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseProtocol {
    /// PostgreSQL's, which Redshift speaks too.
    Postgres,
    /// MySQL's.
    MySql,
}

/// A database that runs until it is dropped.
#[derive(Debug)]
pub struct TlsDatabase {
    address: SocketAddr,
    accepting: JoinHandle<()>,
}

impl TlsDatabase {
    /// What it answers every login with.
    pub const REFUSAL: &'static str = "this database lets nobody in";

    /// Starts one that shows the certificate of `tls`.
    pub async fn start(protocol: DatabaseProtocol, tls: ServerConfig) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let acceptor = TlsAcceptor::from(Arc::new(tls));
        let accepting = tokio::spawn(async move {
            // Ended with this task, and the connections with them.
            let mut clients = JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                clients.spawn(async move {
                    match protocol {
                        DatabaseProtocol::Postgres => refuse_as_postgres(stream, acceptor).await,
                        DatabaseProtocol::MySql => refuse_as_mysql(stream, acceptor).await,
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

async fn refuse_as_postgres(mut stream: TcpStream, acceptor: TlsAcceptor) -> std::io::Result<()> {
    // The driver asks for TLS: a length and a number.
    stream.read_exact(&mut [0; 8]).await?;
    stream.write_all(b"S").await?;
    let mut stream = acceptor.accept(stream).await?;
    let length = stream.read_u32().await? as usize;
    stream
        .read_exact(&mut vec![0; length.saturating_sub(4)])
        .await?;
    let mut fields = Vec::new();
    for (kind, value) in [
        (b'S', "FATAL"),
        (b'C', "28000"),
        (b'M', TlsDatabase::REFUSAL),
    ] {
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

async fn refuse_as_mysql(mut stream: TcpStream, acceptor: TlsAcceptor) -> std::io::Result<()> {
    write_mysql_packet(&mut stream, 0, MYSQL_GREETING).await?;
    // The driver asks for TLS: a packet of 32 bytes.
    stream.read_exact(&mut [0; 36]).await?;
    let mut stream = acceptor.accept(stream).await?;
    let mut header = [0; 4];
    stream.read_exact(&mut header).await?;
    let [low, middle, high, number] = header;
    let length = u32::from_le_bytes([low, middle, high, 0]) as usize;
    stream.read_exact(&mut vec![0; length]).await?;
    let mut refusal = vec![0xff];
    refusal.extend_from_slice(&1045_u16.to_le_bytes());
    refusal.extend_from_slice(b"#28000");
    refusal.extend_from_slice(TlsDatabase::REFUSAL.as_bytes());
    write_mysql_packet(&mut stream, number.wrapping_add(1), &refusal).await?;
    stream.shutdown().await
}

async fn write_mysql_packet<S: AsyncWrite + Unpin>(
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
