//! The connections themselves: who holds the key, how they end, and what a client may ask of
//! them.

use crate::{reach, serving, told, trusting, TestResult, TAKEN};
use ou_rustls::{BlockingStream, Check, Connector, Identity, Options, Roots, TlsError};
use ou_rustls::{Unfinished, Version};
use ou_tls::testing::{Certificate, Server, Speaks, TestError, UsedBy, Wanted, HOST};
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use std::io::{self, Read, Write};
use std::net::TcpStream as Blocking;
use std::sync::Arc;
use std::thread;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Shows one certificate, whatever key it has.
#[derive(Debug)]
struct Shows(Arc<CertifiedKey>);

impl ResolvesServerCert for Shows {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.0))
    }
}

/// A server that shows `certificate` and has the key of `other`.
async fn with_the_key_of(
    certificate: &Certificate,
    other: &Certificate,
    version: &'static rustls::SupportedProtocolVersion,
) -> Result<Server, TestError> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let key = PrivateKeyDer::from_pem_slice(other.key_pem()?.as_bytes())?;
    let key = provider.key_provider.load_private_key(key)?;
    let chain = vec![CertificateDer::from(certificate.der()?)];
    let shows = Shows(Arc::new(CertifiedKey::new(chain, key)));
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[version])?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(shows));
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    Server::start(move |stream| {
        let acceptor = acceptor.clone();
        async move {
            if let Ok(mut stream) = acceptor.accept(stream).await {
                let _ = stream.read(&mut [0; 64]).await;
            }
        }
    })
    .await
}

/// A certificate is public. Only who has its key is its server, also where it is not checked.
#[tokio::test]
async fn the_server_has_to_hold_the_certificates_key() -> TestResult {
    for wanted in [
        Wanted::default(),
        Wanted::plain_self_signed(),
        Wanted::version_1(),
    ] {
        let own = Certificate::self_signed(wanted)?;
        let other = Certificate::self_signed(wanted)?;
        for version in [&rustls::version::TLS12, &rustls::version::TLS13] {
            for check in [Check::Required, Check::ChainOnly, Check::Skipped] {
                let client = trusting(&[&own], check)?;
                let server = with_the_key_of(&own, &own, version).await?;
                assert_eq!(reach(&server, &client, HOST).await?, TAKEN, "{wanted:?}");
                let server = with_the_key_of(&own, &other, version).await?;
                let came = reach(&server, &client, HOST).await?;
                assert!(
                    came.contains("BadSignature"),
                    "{wanted:?} {version:?}: {came}"
                );
            }
        }
    }
    Ok(())
}

/// Only a MySQL is offered the key exchange of MySQL 5.7: another server could choose it for a
/// group of its own, and would be lost. A newer MySQL is reached as before.
#[tokio::test]
async fn a_mysql_alone_is_offered_the_key_exchange_of_mysql_5_7() -> TestResult {
    let own = Certificate::self_signed(Wanted::default())?;
    let roots = Roots::of_pem(own.pem()?.as_bytes());
    let client = |mysql| {
        let options = Options {
            mysql,
            ..Options::default()
        };
        Connector::new(&roots, options)
    };
    let old = serving(Speaks::MySql57, &own).await?;
    let refused = reach(&old, &client(false)?, HOST).await?;
    assert!(refused.contains("handshake failure"), "{refused}");
    let newer = [Speaks::Tls13, Speaks::Tls12("DHE+AESGCM:ECDHE+AESGCM")];
    for speaks in [&[Speaks::MySql57][..], &newer].concat() {
        let server = serving(speaks, &own).await?;
        let came = reach(&server, &client(true)?, HOST).await?;
        assert_eq!(came, TAKEN, "{speaks:?}");
    }
    Ok(())
}

/// Who is to be reached at a host whose certificate was made for another name.
#[tokio::test]
async fn another_name_can_be_asked_for_and_checked() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let server = serving(Speaks::Tls13, &root.sign(Wanted::default())?).await?;
    let named = |name: &str| {
        let options = Options {
            server_name: Some(name.to_string()),
            ..Options::default()
        };
        Connector::new(&Roots::of_pem(root.pem()?.as_bytes()), options).map_err(TestError::from)
    };
    assert_eq!(reach(&server, &named(HOST)?, "localhost").await?, TAKEN);
    // An address is checked, and asked for by no name.
    assert_eq!(reach(&server, &named("127.0.0.1")?, "db").await?, TAKEN);
    // An empty one leaves the host to be checked.
    assert_eq!(reach(&server, &named("")?, HOST).await?, TAKEN);
    let refused = reach(&server, &named("")?, "db").await?;
    assert!(
        refused.contains("Host: db. is not in the cert's altnames"),
        "{refused}"
    );
    let client = trusting(&[&root], Check::Required)?;
    let refused = reach(&server, &client, "a name with spaces").await?;
    assert!(refused.contains("no certificate can name"), "{refused}");
    let unusable = named("a name with spaces").err().ok_or("it was taken")?;
    assert!(
        unusable.to_string().contains("Invalid TLS servername"),
        "{unusable}"
    );
    Ok(())
}

/// What a server that wants a client's certificate says of one that shows none: over TLS 1.3
/// only once the connection stands, and over TLS 1.2 what it says of any other failure too.
#[tokio::test]
async fn a_client_shows_its_certificate_to_a_server_that_asks() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let of_a_client = root.sign(Wanted {
        used_by: UsedBy::Clients,
        ..Wanted::default()
    })?;
    let certificate = root.sign(Wanted::default())?;
    let shown = Identity::from_pem(
        of_a_client.pem()?.as_bytes(),
        of_a_client.key_pem()?.as_bytes(),
        None,
    )?;
    let roots = Roots::of_pem(root.pem()?.as_bytes());
    for speaks in [Speaks::Tls13, Speaks::Tls12("ECDHE+AESGCM")] {
        let server = Server::answering(speaks.server(&certificate, Some(&root))?, "ok").await?;
        for (identity, expected) in [(Some(shown.clone()), "ok"), (None, "")] {
            let options = Options {
                identity,
                ..Options::default()
            };
            let client = Connector::new(&roots, options)?;
            let stream = TcpStream::connect(server.address).await?;
            let mut answer = String::new();
            let ask = async {
                let mut stream = client.connect(HOST, stream).await?;
                stream.write_all(b"hello").await?;
                stream.read_to_string(&mut answer).await
            };
            match (expected, ask.await) {
                ("ok", asked) => {
                    asked?;
                    assert_eq!(answer, "ok", "{speaks:?}");
                }
                (_, asked) => {
                    let error = asked.err().ok_or("it was let in")?;
                    let reason = TlsError::of(&error).ok_or("not one of TLS")?;
                    let is_told = speaks == Speaks::Tls13;
                    assert_eq!(reason.is_of_clients_certificate(), is_told, "{reason}");
                    assert!(
                        is_told || reason.to_string().contains("alert 40"),
                        "{reason}"
                    );
                    assert!(!reason.is_of_certificate(), "{speaks:?}: {reason}");
                }
            }
        }
    }
    let alert = "the server ended the TLS connection (alert 116, certificate required)";
    let error = rustls::Error::AlertReceived(rustls::AlertDescription::CertificateRequired);
    assert_eq!(TlsError::of_rustls(&error).to_string(), alert);
    Ok(())
}

#[test]
fn what_cannot_be_used_is_told() -> TestResult {
    let own = Certificate::self_signed(Wanted::default())?;
    let other = Certificate::self_signed(Wanted::default())?;
    let refused = |certificate: &str, key: &str| {
        Identity::from_pem(certificate.as_bytes(), key.as_bytes(), None)
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default()
    };
    let (pem, key) = (own.pem()?, own.key_pem()?);
    assert_eq!(refused(&pem, &key), "");
    // Both may stand in one text.
    assert_eq!(refused(&format!("{key}{pem}"), &format!("{key}{pem}")), "");
    for (certificate, key, words) in [
        ("", key.as_str(), "No valid certificates found"),
        (&pem, "", "No valid private key found"),
        (
            &pem,
            &own.encrypted_key_pem("secret")?,
            "Encrypted TLS private keys",
        ),
    ] {
        let told = refused(certificate, key);
        assert!(told.contains(words), "{told}");
    }
    assert!(Identity::from_pkcs12(&own.pkcs12("")?, "").is_err());

    let unusable = |options| {
        Connector::new(&Roots::public(), options)
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default()
    };
    let not_its_key = Identity::from_pem(pem.as_bytes(), other.key_pem()?.as_bytes(), None)?;
    let not_its_key = unusable(Options {
        identity: Some(not_its_key),
        ..Options::default()
    });
    assert!(not_its_key.contains("KeyMismatch"), "{not_its_key}");
    let too_old = unusable(Options {
        max_version: Some(Version::Tls11),
        ..Options::default()
    });
    assert!(too_old.contains("only TLSv1.2 and TLSv1.3"), "{too_old}");
    for ciphers in ["AES128-SHA", "", "nothing:!of:these"] {
        let none = unusable(Options {
            ciphers: Some(ciphers.to_string()),
            ..Options::default()
        });
        assert_eq!(
            none, "TLS could not be set up: no cipher match",
            "{ciphers}"
        );
    }
    Ok(())
}

/// What is no server of TLS, and one that hangs up, are told from a certificate that is refused.
#[tokio::test]
async fn what_ends_a_handshake_is_told() -> TestResult {
    let own = Certificate::self_signed(Wanted::default())?;
    let client = trusting(&[&own], Check::Required)?;
    let plain = Server::start(|mut stream| async move {
        let _ = stream.write_all(b"220 mail.example.com ESMTP\r\n").await;
        let _ = stream.read(&mut [0; 1024]).await;
    })
    .await?;
    let came = reach(&plain, &client, HOST).await?;
    assert!(
        came.ends_with("the server does not speak TLS on this port"),
        "{came}"
    );
    let silent = Server::start(|mut stream| async move {
        // All of it: a server that leaves some unread breaks the connection off instead.
        let _ = stream.read(&mut [0; 16 * 1024]).await;
    })
    .await?;
    let came = reach(&silent, &client, HOST).await?;
    let closed = "ECONNRESET: the server closed the connection before the TLS handshake was done";
    assert_eq!(came, closed);
    Ok(())
}

/// A stream that never waits, and answers two calls of three with `WouldBlock` though it is ready.
#[derive(Debug)]
struct Hesitant {
    stream: Blocking,
    calls: usize,
}

impl Hesitant {
    fn turn(&mut self) -> io::Result<&mut Blocking> {
        self.calls += 1;
        match self.calls % 3 {
            0 => Ok(&mut self.stream),
            _ => Err(io::ErrorKind::WouldBlock.into()),
        }
    }
}

impl Read for Hesitant {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.turn()?.read(buf)
    }
}

impl Write for Hesitant {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.turn()?.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.turn()?.flush()
    }
}

fn until_ready<T>(mut step: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match step() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::yield_now(),
            done => return done,
        }
    }
}

/// A connection as sqlx makes it, over a stream that is not always ready.
fn connect(client: &Connector, server: &Server) -> io::Result<BlockingStream<Hesitant>> {
    let stream = Blocking::connect(server.address)?;
    stream.set_nonblocking(true)?;
    let stream = Hesitant { stream, calls: 0 };
    let mut made = client.connect_blocking(HOST, stream);
    loop {
        match made {
            Ok(stream) => return Ok(stream),
            Err(Unfinished::Failed(error)) => return Err(error),
            Err(Unfinished::Waiting(handshake)) => {
                thread::yield_now();
                made = handshake.go_on();
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_that_is_not_ready_is_taken_up_again() -> TestResult {
    let own = Certificate::self_signed(Wanted::plain_self_signed())?;
    let other = Certificate::self_signed(Wanted::plain_self_signed())?;
    // More than one record of TLS holds.
    let much = vec![7; 100_000];
    for speaks in [Speaks::Tls13, Speaks::Tls12("ECDHE+AESGCM")] {
        let server = Server::answering(speaks.server(&own, None)?, much.clone()).await?;
        let client = trusting(&[&own], Check::Required)?;
        let mut stream = connect(&client, &server)?;
        assert_eq!(stream.problem(), None);
        until_ready(|| stream.write(b"hello"))?;
        until_ready(|| stream.flush())?;
        let mut answer = Vec::new();
        while answer.len() < much.len() {
            let mut some = [0; 4096];
            match until_ready(|| stream.read(&mut some))? {
                0 => break,
                read => answer.extend_from_slice(&some[..read]),
            }
        }
        assert_eq!(answer, much, "{speaks:?}");
        until_ready(|| stream.shutdown())?;
        let refused = connect(&trusting(&[&other], Check::Required)?, &server);
        let refused = refused.err().ok_or("it was taken")?;
        assert_eq!(
            told(&refused),
            "DEPTH_ZERO_SELF_SIGNED_CERT: self-signed certificate"
        );
    }
    Ok(())
}
