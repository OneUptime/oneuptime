//! reqwest over this crate: what a client of its default backend reaches, trusts and says.

use native_tls::{
    Certificate as Trusted, HandshakeError, Protocol, TlsConnector, TlsConnectorBuilder,
};
use ou_tls::testing::{
    accept, Certificate, Key, Server, Speaks, TestError, UsedBy, Valid, Wanted, HOST,
};
use ou_tls::{Check, Connector, Options, Roots, Session, TlsError, Watcher};
use reqwest::{Client, ClientBuilder};
use std::error::Error;
use std::io::{self, Write};
use std::sync::mpsc;
use std::time::Duration;
use tokio::io::AsyncReadExt;

type TestResult = Result<(), TestError>;

const ANSWER: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";

async fn site(speaks: Speaks, certificate: &Certificate) -> Result<Server, TestError> {
    Server::answering(speaks.server(certificate, None)?, ANSWER).await
}

/// What a client made by `builder` gets from `https://tls.example.com`, which is `server`.
async fn get(server: &Server, builder: ClientBuilder) -> Result<String, reqwest::Error> {
    let client = builder
        .timeout(Duration::from_secs(20))
        .resolve(HOST, server.address)
        .build()?;
    let url = format!("https://{HOST}:{}/", server.port());
    client.get(url).send().await?.text().await
}

/// The reason of TLS among `error`'s causes.
fn reason(error: &reqwest::Error) -> Option<TlsError> {
    let mut cause: Option<&(dyn Error + 'static)> = Some(error);
    while let Some(error) = cause {
        if let Some(found) = error.downcast_ref::<native_tls::Error>() {
            return TlsError::of(found.get_ref()).cloned();
        }
        cause = match error.downcast_ref::<io::Error>() {
            Some(error) => match error.get_ref() {
                Some(inner) => Some(inner),
                None => error.source(),
            },
            None => error.source(),
        };
    }
    None
}

fn trusted(authority: &Certificate) -> Result<reqwest::Certificate, TestError> {
    Ok(reqwest::Certificate::from_der(&authority.der()?)?)
}

#[tokio::test]
async fn a_client_reaches_the_five_kinds_of_site() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let certificate = root.sign(Wanted::default())?;
    for (speaks, _) in Speaks::SITES {
        let server = site(speaks, &certificate).await?;
        let checked = Client::builder().add_root_certificate(trusted(&root)?);
        assert_eq!(get(&server, checked).await?, "ok", "{speaks:?}");
        let unchecked = Client::builder().danger_accept_invalid_certs(true);
        assert_eq!(get(&server, unchecked).await?, "ok", "{speaks:?}");
    }
    Ok(())
}

/// The certificates people make themselves are taken with their authority, and any one is taken
/// where no certificate is checked.
#[tokio::test]
async fn a_client_takes_the_certificates_node_took() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let own = Certificate::self_signed(Wanted::plain_self_signed())?;
    for (certificate, authority) in [
        (own.clone(), &own),
        (root.sign(Wanted::version_1())?, &root),
        (root.sign(Wanted::common_name_only())?, &root),
    ] {
        let server = site(Speaks::Tls13, &certificate).await?;
        let checked = Client::builder().add_root_certificate(trusted(authority)?);
        assert_eq!(get(&server, checked).await?, "ok", "{certificate:?}");
    }
    let small = root.sign(Wanted {
        key: Key::Rsa1024,
        valid: Valid::Expired,
        ..Wanted::version_1()
    })?;
    let server = site(Speaks::Tls13, &small).await?;
    let unchecked = Client::builder().danger_accept_invalid_certs(true);
    assert_eq!(get(&server, unchecked).await?, "ok");
    Ok(())
}

/// What is refused stays refused, and the reason is among the causes of reqwest's error.
#[tokio::test]
async fn a_client_says_why_it_refused() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
    let good = Wanted::default();
    let expired = Wanted {
        valid: Valid::Expired,
        ..good
    };
    let elsewhere = Wanted {
        names: &["other.example.com"],
        ..good
    };
    let unknown = "unable to verify the first certificate";
    for (speaks, wanted, authority, expected) in [
        (Speaks::Tls13, good, &other, unknown),
        (Speaks::Tls13, expired, &root, "certificate has expired"),
        (Speaks::Tls13, elsewhere, &root, "DNS:other.example.com"),
        (
            Speaks::Tls12("AES256-CCM8"),
            good,
            &root,
            "no common cipher",
        ),
        (Speaks::Tls11, good, &root, "no common TLS version"),
    ] {
        let server = site(speaks, &root.sign(wanted)?).await?;
        let client = Client::builder().add_root_certificate(trusted(authority)?);
        let error = get(&server, client).await.err().ok_or("it was taken")?;
        let reason = reason(&error).ok_or("no reason of TLS")?.to_string();
        assert!(reason.contains(expected), "{reason}");
        // Printed with its causes, the words appear once.
        let mut words = error.to_string();
        let mut cause = error.source();
        while let Some(error) = cause {
            words = format!("{words}: {error}");
            cause = error.source();
        }
        assert_eq!(words.matches(expected).count(), 1, "{words}");
    }
    Ok(())
}

/// HTTP/2 is what a server that has it is asked for: the names of ALPN reach OpenSSL.
#[tokio::test]
async fn a_client_speaks_http_2_with_a_server_that_does() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let context = Speaks::Http2.server(&root.sign(Wanted::default())?, None)?;
    let (say, heard) = mpsc::channel();
    let server = Server::start(move |stream| {
        let (context, say) = (context.clone(), say.clone());
        async move {
            if let Ok(mut stream) = accept(&context, stream).await {
                let mut first = [0; 14];
                let _ = stream.read_exact(&mut first).await;
                let _ = say.send(first);
            }
        }
    })
    .await?;
    let client = Client::builder().add_root_certificate(trusted(&root)?);
    assert!(
        get(&server, client).await.is_err(),
        "the server says nothing"
    );
    assert_eq!(
        &heard.recv_timeout(Duration::from_secs(5))?,
        b"PRI * HTTP/2.0"
    );
    Ok(())
}

/// The three ways to say what is trusted: the certificates added alone, a connector of
/// [`ou_tls`]'s, and without a word this process's roots.
#[tokio::test]
async fn a_client_trusts_what_it_is_told_to() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
    let server = site(Speaks::Tls13, &root.sign(Wanted::default())?).await?;
    let alone = Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(trusted(&root)?);
    assert_eq!(get(&server, alone).await?, "ok");
    assert!(get(&server, Client::builder()).await.is_err());

    let given = |authority: &Certificate, check| {
        let options = Options {
            check,
            ..Options::default()
        };
        let connector = Connector::new(&Roots::of_pem(authority.pem()?.as_bytes()), options)?;
        let connector = TlsConnector::from(connector);
        Ok::<_, TestError>(Client::builder().use_preconfigured_tls(connector))
    };
    assert_eq!(get(&server, given(&root, Check::Required)?).await?, "ok");
    assert!(get(&server, given(&other, Check::Required)?).await.is_err());
    assert_eq!(get(&server, given(&other, Check::Skipped)?).await?, "ok");

    // The original reads one certificate of a PEM text, this one reads all.
    let bundle = [other.pem()?, root.pem()?].concat();
    let connector = TlsConnector::builder()
        .disable_built_in_roots(true)
        .add_root_certificate(Trusted::from_pem(bundle.as_bytes())?)
        .build()?;
    let client = Client::builder().use_preconfigured_tls(connector);
    assert_eq!(get(&server, client).await?, "ok");
    let unreadable = Trusted::from_pem(b"no certificate").err();
    let expected = "TLS could not be set up: the CA given holds no certificate that can be read";
    assert_eq!(
        unreadable.map(|error| error.to_string()).as_deref(),
        Some(expected)
    );
    assert!(Trusted::from_der(b"no certificate").is_err());
    Ok(())
}

/// Tells the child of the test below that it is one.
const CHILD: &str = "NATIVE_TLS_TEST_AUTHORITY";

/// A CA named for one server is trusted alone, as Node's `ca` was. That is all sqlx says. What
/// reqwest adds is trusted beside this process's roots, one of which comes from the file
/// `NODE_EXTRA_CA_CERTS` names. A process reads that once, so the test runs itself again.
#[tokio::test]
async fn an_added_certificate_is_trusted_alone_unless_told_otherwise() -> TestResult {
    let Some(file) = std::env::var_os(CHILD) else {
        let own = Certificate::self_signed(Wanted::authority("House Root"))?;
        let mut file = tempfile::NamedTempFile::new()?;
        file.write_all([own.pem()?, own.key_pem()?].concat().as_bytes())?;
        file.flush()?;
        let test = "an_added_certificate_is_trusted_alone_unless_told_otherwise";
        let child = std::process::Command::new(std::env::current_exe()?)
            .args([test, "--exact"])
            .env(CHILD, file.path())
            .env("NODE_EXTRA_CA_CERTS", file.path())
            .output()?;
        let said = String::from_utf8_lossy(&child.stdout);
        let is_good = child.status.success() && said.contains("1 passed");
        assert!(is_good, "{said}");
        return Ok(());
    };
    let own = Certificate::from_pem(&std::fs::read(file)?)?;
    let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
    let server = site(Speaks::Tls13, &own.sign(Wanted::default())?).await?;
    let given = |builder: &TlsConnectorBuilder| {
        let connector = builder.build()?;
        Ok::<_, TestError>(Client::builder().use_preconfigured_tls(connector))
    };
    let mut builder = TlsConnector::builder();
    assert_eq!(get(&server, given(&builder)?).await?, "ok");
    builder.add_root_certificate(Trusted::from_der(&other.der()?)?);
    let refused = get(&server, given(&builder)?).await.err();
    assert!(refused.as_ref().and_then(reason).is_some(), "{refused:?}");
    builder.disable_built_in_roots(false);
    assert_eq!(get(&server, given(&builder)?).await?, "ok");
    let added = Client::builder().add_root_certificate(trusted(&other)?);
    assert_eq!(get(&server, added).await?, "ok");
    Ok(())
}

/// The website monitors ask the issuer of a site's certificate whether it still stands, so they
/// need what the site showed. reqwest gives it to nobody.
#[tokio::test]
async fn a_watcher_sees_what_a_site_showed() -> TestResult {
    let ocsp_response = [0x30, 3, 0x0a, 1, 6];
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
    let between = root.sign(Wanted::authority("Lab Intermediate"))?;
    let shown = between
        .sign(Wanted::default())?
        .sent_with(&between)
        .stapled_with(&ocsp_response);
    let server = site(Speaks::Tls13, &shown).await?;
    let (say, heard) = mpsc::channel();
    let watcher = Watcher::new(move |session: Session<'_>, took| {
        let response = session.ocsp_response();
        let _ = say.send(((session.certificates(), response), !took.is_zero()));
    });
    // A server that is refused is not shown.
    for (authority, is_taken) in [(&root, true), (&shown, true), (&other, false)] {
        let options = Options {
            ocsp: true,
            watcher: Some(watcher.clone()),
            ..Options::default()
        };
        let connector = Connector::new(&Roots::of_pem(authority.pem()?.as_bytes()), options)?;
        let client = Client::builder().use_preconfigured_tls(TlsConnector::from(connector));
        assert_eq!(get(&server, client).await.is_ok(), is_taken);
        let expected = (
            vec![shown.der()?, between.der()?],
            Some(ocsp_response.to_vec()),
        );
        assert_eq!(heard.try_recv().ok(), is_taken.then_some((expected, true)));
    }
    Ok(())
}

#[tokio::test]
async fn a_client_shows_its_own_certificate() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let own = root.sign(Wanted {
        common_name: "reporter",
        names: &[],
        used_by: UsedBy::Clients,
        ..Wanted::default()
    })?;
    let strict = Speaks::Tls13.server(&root.sign(Wanted::default())?, Some(&root))?;
    let server = Server::answering(strict, ANSWER).await?;
    let client = || Ok::<_, TestError>(Client::builder().add_root_certificate(trusted(&root)?));
    let (certificate, secret) = (own.pem()?, "open sesame");
    for identity in [
        reqwest::Identity::from_pkcs8_pem(certificate.as_bytes(), own.key_pem()?.as_bytes())?,
        reqwest::Identity::from_pkcs8_pem(
            certificate.as_bytes(),
            own.old_key_pem(None)?.as_bytes(),
        )?,
        reqwest::Identity::from_pkcs12_der(&own.pkcs12(secret)?, secret)?,
    ] {
        assert_eq!(get(&server, client()?.identity(identity)).await?, "ok");
    }
    assert!(get(&server, client()?).await.is_err());
    Ok(())
}

/// The switches sqlx, fred and tiberius use beside those above.
#[tokio::test]
async fn a_connector_does_what_its_builder_says() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let server = site(Speaks::Anything, &root.sign(Wanted::default())?).await?;
    let address = server.address;
    let mut builder = TlsConnector::builder();
    builder
        .disable_built_in_roots(true)
        .add_root_certificate(Trusted::from_der(&root.der()?)?);
    let connect = move |connector: TlsConnector, host: &'static str| async move {
        let connected = tokio::task::spawn_blocking(move || {
            let stream = std::net::TcpStream::connect(address)?;
            match connector.connect(host, stream) {
                Ok(stream) => Ok(stream),
                Err(HandshakeError::Failure(error)) => Err(TestError::from(error)),
                Err(HandshakeError::WouldBlock(_)) => Err("it does not block".into()),
            }
        });
        connected.await?
    };
    assert!(connect(builder.build()?, HOST).await.is_ok());
    let refused = connect(builder.build()?, "10.0.0.1").await.err();
    let refused = refused.ok_or("it was taken")?;
    assert!(
        format!("{refused:?}").contains("10.0.0.1 is not in"),
        "{refused:?}"
    );
    builder.danger_accept_invalid_hostnames(true);
    assert!(connect(builder.build()?, "10.0.0.1").await.is_ok());

    builder
        .request_alpns(&["h2"])
        .max_protocol_version(Some(Protocol::Tlsv12));
    let stream = connect(builder.build()?, HOST).await?;
    assert_eq!(stream.negotiated_alpn()?, Some(b"h2".to_vec()));
    let shown = stream.peer_certificate()?.ok_or("no certificate")?;
    assert_ne!(shown.to_der()?, root.der()?);
    builder.min_protocol_version(Some(Protocol::Tlsv13));
    assert!(builder.build().is_err(), "no version is left");
    Ok(())
}
