//! What goes over a connection that stands, and how it ends.

use crate::{client, serving, told, trusting, TestResult, NO_CERTIFICATE_SHOWN};
use ou_tls::testing::{accept, Certificate, Server, Speaks, Wanted, HOST};
use ou_tls::Options;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};

/// The two ways a connection is encrypted: a cipher of TLS 1.3, and one in CBC mode.
const BOTH: [Speaks; 2] = [Speaks::Tls13, Speaks::Tls12("ECDHE-RSA-AES256-SHA384")];

/// 5 MB there and back, through a server that sends every byte back.
#[tokio::test]
async fn much_goes_both_ways_unchanged() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let certificate = root.sign(Wanted::default())?;
    let sent: Vec<u8> = (0..5_000_000_u32).map(|n| (n % 251) as u8).collect();
    for speaks in BOTH {
        let server = speaks.server(&certificate, None)?;
        let server = Server::start(move |stream| {
            let server = server.clone();
            async move {
                if let Ok(stream) = accept(&server, stream).await {
                    let (mut from, mut to) = tokio::io::split(stream);
                    let _ = tokio::io::copy(&mut from, &mut to).await;
                    let _ = to.shutdown().await;
                }
            }
        })
        .await?;
        let stream = TcpStream::connect(server.address).await?;
        let stream = trusting(&root)?.connect(HOST, stream).await?;
        let (mut from, mut to) = tokio::io::split(stream);
        let out = sent.clone();
        let writing = tokio::spawn(async move {
            to.write_all(&out).await?;
            to.shutdown().await
        });
        let mut back = Vec::new();
        timeout(Duration::from_secs(60), from.read_to_end(&mut back)).await??;
        writing.await??;
        assert_eq!(back.len(), sent.len(), "{speaks:?}");
        assert!(back == sent, "{speaks:?}: the bytes differ");
    }
    Ok(())
}

/// A server that closes the connection without saying so ends the answer, as it did for Node.
/// Many devices and old mail servers close so.
#[tokio::test]
async fn an_answer_may_end_without_close_notify() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let certificate = root.sign(Wanted::default())?;
    for speaks in BOTH {
        let server = speaks.server(&certificate, None)?;
        let server = Server::start(move |stream| {
            let server = server.clone();
            async move {
                if let Ok(mut stream) = accept(&server, stream).await {
                    let _ = stream.read(&mut [0; 64]).await;
                    let _ = stream.write_all(b"the whole answer").await;
                    // The TCP connection alone is closed.
                    let _ = stream.get_mut().shutdown().await;
                }
            }
        })
        .await?;
        let stream = TcpStream::connect(server.address).await?;
        let mut stream = trusting(&root)?.connect(HOST, stream).await?;
        stream.write_all(b"a question").await?;
        let mut answer = String::new();
        timeout(Duration::from_secs(20), stream.read_to_string(&mut answer)).await??;
        assert_eq!(answer, "the whole answer", "{speaks:?}");
    }
    Ok(())
}

/// The shortest OCSP response there is: `unauthorized`.
const OCSP_RESPONSE: [u8; 5] = [0x30, 3, 0x0a, 1, 6];

/// What was agreed on is there to be read: the version, the protocol (ALPN), the certificates and
/// whom the server's is for, and the OCSP response if it was asked for.
#[tokio::test]
async fn a_connection_says_what_it_agreed_on() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let between = root.sign(Wanted::authority("Lab Intermediate"))?;
    let certificate = between
        .sign(Wanted::default())?
        .sent_with(&between)
        .stapled_with(&OCSP_RESPONSE);
    for (speaks, protocol) in [(Speaks::Tls13, "TLSv1.3"), (BOTH[1], "TLSv1.2")] {
        let server = serving(speaks, &certificate).await?;
        for (offered, agreed) in [
            (vec![], None),
            (vec!["http/1.1"], Some("http/1.1")),
            (vec!["h2", "imap"], Some("h2")),
            (vec!["imap"], None),
        ] {
            let options = Options {
                ocsp: agreed.is_some(),
                alpn: offered
                    .iter()
                    .map(|name| name.as_bytes().to_vec())
                    .collect(),
                ..Options::default()
            };
            let stream = TcpStream::connect(server.address).await?;
            let stream = client(&root, options)?.connect(HOST, stream).await?;
            let session = stream.session();
            assert_eq!(session.protocol(), protocol);
            assert_eq!(session.alpn(), agreed.map(str::as_bytes), "{offered:?}");
            let expected = agreed.map(|_| OCSP_RESPONSE.to_vec());
            assert_eq!(
                session.ocsp_response(),
                expected,
                "asked for with a protocol"
            );
            assert_eq!(
                session.certificates(),
                [certificate.der()?, between.der()?],
                "its own first, then the one between",
            );
            let server_is = ("CN".to_string(), HOST.to_string());
            assert_eq!(session.subject(), [server_is]);
        }
    }
    let options = Options {
        alpn: vec![Vec::new()],
        ..Options::default()
    };
    assert!(client(&root, options).is_err());
    Ok(())
}

/// A server that hangs up says why first. Whoever only writes to it is told that too, and so is
/// whoever goes on after that.
#[tokio::test]
async fn why_a_server_hung_up_is_told_to_whoever_writes() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let certificate = root.sign(Wanted::default())?;
    // A client is done with the handshake of TLS 1.3 before the server sees its certificate.
    let server = Speaks::Tls13.server(&certificate, Some(&root))?;
    let server = Server::answering(server, "taken").await?;
    let stream = TcpStream::connect(server.address).await?;
    let mut stream = trusting(&root)?.connect(HOST, stream).await?;
    let hung_up = async {
        loop {
            if let Err(error) = stream.write_all(b"?").await {
                return error;
            }
            sleep(Duration::from_millis(5)).await;
        }
    };
    let hung_up = timeout(Duration::from_secs(20), hung_up).await?;
    assert_eq!(told(&hung_up), NO_CERTIFICATE_SHOWN);
    let read = stream.read(&mut [0; 64]).await;
    let written = stream.write_all(b"?").await;
    for after in [read.err(), written.err()] {
        let after = after.ok_or("the connection still stands")?;
        assert_eq!(told(&after), NO_CERTIFICATE_SHOWN);
    }
    Ok(())
}
