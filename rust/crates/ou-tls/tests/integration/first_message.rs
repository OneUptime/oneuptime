//! What a connection offers, read from its first message: what Node 26's had.

use crate::{trusting, TestResult};
use ou_tls::testing::{Certificate, Server, Wanted, HOST};
use std::sync::mpsc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

/// The ciphers of Node 26.15's first message, in its order.
const NODE_CIPHERS: &str = "1302 1303 1301 c02f c02b c030 c02c 009e c027 0067 c028 006b 00a3 009f \
    cca9 cca8 ccaa c0ad c09f c05d c061 c057 c053 00a2 c0ac c09e c05c c060 c056 c052 c024 006a \
    c023 0040 c00a c014 0039 0038 c009 c013 0033 0032 009d c09d c051 009c c09c c050 003d 003c \
    0035 002f";
/// Its key exchanges: X25519MLKEM768, X25519, P-256, X448, P-384, P-521, ffdhe2048, ffdhe3072.
const NODE_GROUPS: &str = "11ec 001d 0017 001e 0018 0019 0100 0101";
/// Its versions: TLS 1.3 and 1.2.
const NODE_VERSIONS: &str = "0304 0303";

const SERVER_NAME: u16 = 0;
const GROUPS: u16 = 10;
const ALPN: u16 = 16;
const VERSIONS: u16 = 43;

/// The first message of a TLS client: its ciphers and its extensions.
#[derive(Debug, Default)]
struct FirstMessage {
    ciphers: Vec<u8>,
    extensions: Vec<(u16, Vec<u8>)>,
}

impl FirstMessage {
    /// Reads the bytes a client sent: one record with one handshake message.
    fn read(bytes: &[u8]) -> Option<Self> {
        // The headers, the version and the random bytes.
        let rest = bytes.get(5 + 4 + 2 + 32..)?;
        let (_session, rest) = prefixed(rest, 1)?;
        let (ciphers, rest) = prefixed(rest, 2)?;
        let (_compression, rest) = prefixed(rest, 1)?;
        let (mut extensions, _) = prefixed(rest, 2)?;
        let mut message = Self {
            ciphers: ciphers.to_vec(),
            extensions: Vec::new(),
        };
        while let Some((kind, rest)) = extensions.split_at_checked(2) {
            let (content, rest) = prefixed(rest, 2)?;
            message
                .extensions
                .push((u16::from_be_bytes([kind[0], kind[1]]), content.to_vec()));
            extensions = rest;
        }
        Some(message)
    }

    fn extension(&self, kind: u16) -> Option<&[u8]> {
        self.extensions
            .iter()
            .find(|(found, _)| *found == kind)
            .map(|(_, content)| content.as_slice())
    }
}

/// What follows a length of `size` bytes, and what comes after it.
fn prefixed(bytes: &[u8], size: usize) -> Option<(&[u8], &[u8])> {
    let (length, rest) = bytes.split_at_checked(size)?;
    let length = length
        .iter()
        .fold(0, |sum, byte| sum * 256 + usize::from(*byte));
    rest.split_at_checked(length)
}

/// Numbers of two bytes each, as the constants above write them.
fn numbers(bytes: &[u8]) -> String {
    let numbers: Vec<String> = bytes
        .chunks(2)
        .map(|two| two.iter().map(|byte| format!("{byte:02x}")).collect())
        .collect();
    numbers.join(" ")
}

#[tokio::test]
async fn a_connection_offers_what_nodes_did() -> TestResult {
    let (say, heard) = mpsc::channel();
    let server = Server::start(move |mut stream| {
        let say = say.clone();
        async move {
            let mut read = vec![0; 8192];
            let length = stream.read(&mut read).await.unwrap_or_default();
            read.truncate(length);
            let _ = say.send(read);
        }
    })
    .await?;
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let client = trusting(&root)?;
    let first = |host: &'static str| {
        let (client, address) = (client.clone(), server.address);
        let heard = &heard;
        async move {
            let stream = TcpStream::connect(address).await?;
            let _ = client.connect(host, stream).await;
            let bytes = heard.recv_timeout(Duration::from_secs(5))?;
            let message = FirstMessage::read(&bytes).ok_or("not a first message")?;
            Ok::<_, ou_tls::testing::TestError>(message)
        }
    };
    let message = first(HOST).await?;
    assert_eq!(numbers(&message.ciphers), NODE_CIPHERS);
    let groups = message.extension(GROUPS).and_then(|list| list.get(2..));
    assert_eq!(numbers(groups.unwrap_or_default()), NODE_GROUPS);
    let versions = message.extension(VERSIONS).and_then(|list| list.get(1..));
    assert_eq!(numbers(versions.unwrap_or_default()), NODE_VERSIONS);
    let name = message.extension(SERVER_NAME).unwrap_or_default();
    assert!(name.ends_with(HOST.as_bytes()), "{name:?}");
    // Node offers no protocol (ALPN) unless it is told to.
    assert_eq!(message.extension(ALPN), None);

    // An address is not asked for by name, and a name goes without the dot at its end.
    let message = first("127.0.0.1").await?;
    assert_eq!(message.extension(SERVER_NAME), None);
    let message = first("tls.example.com.").await?;
    let name = message.extension(SERVER_NAME).unwrap_or_default();
    assert!(name.ends_with(HOST.as_bytes()), "{name:?}");
    Ok(())
}
