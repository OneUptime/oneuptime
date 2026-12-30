//! A client that shows a certificate of its own.

use crate::{client, told, trusting, TestResult, NO_CERTIFICATE_SHOWN};
use openssl::ssl::SslContext;
use ou_tls::testing::{
    accept, Certificate, Key, Server, Speaks, TestError, UsedBy, Valid, Wanted, HOST,
};
use ou_tls::{Connector, Identity, Options, Roots};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;

/// What the server above answers a client whose certificate it took.
async fn ask(server: &Server, client: &Connector) -> Result<String, TestError> {
    let stream = TcpStream::connect(server.address).await?;
    let mut stream = match client.connect(HOST, stream).await {
        Ok(stream) => stream,
        Err(error) => return Ok(told(&error)),
    };
    let mut answer = String::new();
    let asked = async {
        stream.write_all(b"?").await?;
        stream.read_to_string(&mut answer).await
    };
    Ok(match asked.await {
        Ok(_) => answer,
        Err(error) => told(&error),
    })
}

fn of_a_client(common_name: &'static str) -> Wanted {
    Wanted {
        common_name,
        names: &[],
        used_by: UsedBy::Clients,
        ..Wanted::default()
    }
}

#[test]
fn a_key_is_known_to_be_the_certificates_or_not() -> TestResult {
    let on_a_curve = Wanted {
        key: Key::Ec,
        ..Wanted::default()
    };
    let [one, another, third] =
        [Wanted::default(), Wanted::default(), on_a_curve].map(Certificate::self_signed);
    let (one, another, third) = (one?, another?, third?);
    for (key, is_its_own) in [(&one, true), (&another, false), (&third, false)] {
        let (certificate, key) = (one.pem()?, key.key_pem()?);
        let identity = Identity::from_pem(certificate.as_bytes(), key.as_bytes(), None)?;
        assert_eq!(identity.is_a_pair(), is_its_own);
    }
    Ok(())
}

#[tokio::test]
async fn a_client_certificate_of_every_form_is_shown() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let server = root.sign(Wanted::default())?;
    let between = root.sign(Wanted::authority("Lab Intermediate"))?;
    let own = between.sign(of_a_client("reporter"))?.sent_with(&between);
    let on_a_curve = between
        .sign(Wanted {
            key: Key::Ec,
            ..of_a_client("reporter")
        })?
        .sent_with(&between);
    let secret = "open sesame";
    // `openssl ecparam -genkey` writes the curve before the key.
    let curve = "-----BEGIN EC PARAMETERS-----\nBggqhkjOPQMBBw==\n-----END EC PARAMETERS-----\n";
    let mut identities = vec![Identity::from_pkcs12(&own.pkcs12(secret)?, secret)?];
    for (certificate, key, passphrase) in [
        (&own, own.key_pem()?, None),
        (&own, own.encrypted_key_pem(secret)?, Some(secret)),
        (&own, own.old_key_pem(None)?, None),
        (&own, own.old_key_pem(Some(secret))?, Some(secret)),
        (
            &on_a_curve,
            format!("{curve}{}", on_a_curve.old_key_pem(None)?),
            None,
        ),
    ] {
        let chain = certificate.chain_pem()?;
        let identity = Identity::from_pem(chain.as_bytes(), key.as_bytes(), passphrase);
        let heading = key.lines().next().unwrap_or_default();
        identities.push(identity.map_err(|error| format!("{heading}: {error}"))?);
    }
    for speaks in [Speaks::Tls13, Speaks::Tls12("AES256-GCM-SHA384")] {
        let server = Server::answering(speaks.server(&server, Some(&root))?, "taken").await?;
        for identity in &identities {
            let options = Options {
                identity: Some(identity.clone()),
                ..Options::default()
            };
            assert_eq!(ask(&server, &client(&root, options)?).await?, "taken");
        }
        // Without one the server says what is missing: TLS 1.3 by name, TLS 1.2 cannot.
        let refused = ask(&server, &trusting(&root)?).await?;
        let expected = match speaks {
            Speaks::Tls13 => NO_CERTIFICATE_SHOWN,
            _ => {
                "ERR_SSL_SSL/TLS_ALERT_HANDSHAKE_FAILURE: the server ended the TLS connection \
                 (alert 40, handshake failure)"
            }
        };
        assert_eq!(refused, expected);
    }
    Ok(())
}

/// What cannot be used is said when the client is made, and never shows the key.
#[test]
fn a_client_certificate_that_cannot_be_used_is_told() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let own = root.sign(of_a_client("reporter"))?;
    let another = root.sign(of_a_client("another"))?;
    let (certificate, key) = (own.pem()?, own.key_pem()?);
    let locked = own.encrypted_key_pem("open sesame")?;
    let old = own.old_key_pem(Some("open sesame"))?;
    let broken = "-----BEGIN CERTIFICATE-----\nbm8=\n-----END CERTIFICATE-----\n";
    let bundle = own.pkcs12("open sesame")?;
    let read = |certificate: &str, key: &str, passphrase: Option<&str>| {
        Identity::from_pem(certificate.as_bytes(), key.as_bytes(), passphrase)
    };
    for (refused, expected) in [
        (
            read("", &key, None),
            "the client's certificate is not in PEM",
        ),
        (read(broken, &key, None), "ASN1 lib"),
        (
            read(&certificate, &certificate, None),
            "there is no private key in PEM",
        ),
        (read(&certificate, &locked, None), "needs its passphrase"),
        (read(&certificate, &locked, Some("wrong")), "bad decrypt"),
        (read(&certificate, &old, None), "needs its passphrase"),
        (read(&certificate, &old, Some("wrong")), "bad decrypt"),
        (
            Identity::from_pkcs12(&bundle, "wrong"),
            "mac verify failure",
        ),
        (Identity::from_pkcs12(b"no bundle", ""), ""),
        (Identity::from_pkcs12(&bundle, "a\0b"), "NUL"),
    ] {
        let refused = refused.err().ok_or("it was taken")?.to_string();
        assert!(refused.contains(expected), "{refused}");
        assert!(
            refused.starts_with("TLS could not be set up: "),
            "{refused}"
        );
    }
    let identity = read(&certificate, &another.key_pem()?, None)?;
    assert_eq!(format!("{identity:?}"), "Identity");
    let options = Options {
        identity: Some(identity),
        ..Options::default()
    };
    let refused = Connector::new(&Roots::of_pem(b""), options).err();
    let refused = refused.ok_or("it was taken")?.to_string();
    assert!(refused.contains("key values mismatch"), "{refused}");
    Ok(())
}

/// A server whose certificate is refused, for whatever reason, learns nothing of the client's.
#[tokio::test]
async fn a_refused_server_does_not_see_the_client_certificate() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
    let own = root.sign(of_a_client("reporter"))?;
    let identity = Identity::from_pem(own.pem()?.as_bytes(), own.key_pem()?.as_bytes(), None)?;
    let options = Options {
        identity: Some(identity),
        ..Options::default()
    };
    let client = client(&root, options)?;
    let good = Wanted::default();
    for (certificate, reason) in [
        (other.sign(good)?, "UNABLE_TO_VERIFY_LEAF_SIGNATURE"),
        (
            root.sign(Wanted {
                names: &["other.example.com"],
                ..good
            })?,
            "ERR_TLS_CERT_ALTNAME_INVALID",
        ),
        (
            root.sign(Wanted {
                valid: Valid::Expired,
                ..good
            })?,
            "CERT_HAS_EXPIRED",
        ),
        (
            root.sign(Wanted {
                key: Key::Rsa1024,
                ..good
            })?,
            "UNSPECIFIED: EE certificate key too weak",
        ),
    ] {
        for speaks in [Speaks::Tls13, Speaks::Tls12("AES256-GCM-SHA384")] {
            let refused = refused_by(&client, speaks.server(&certificate, Some(&root))?).await?;
            assert!(refused.starts_with(reason), "{refused}");
        }
    }
    Ok(())
}

/// Why `client` refuses the server `context` makes, whose own handshake must end with that.
async fn refused_by(client: &Connector, context: SslContext) -> Result<String, TestError> {
    let (say, mut heard) = mpsc::unbounded_channel();
    let server = Server::start(move |stream| {
        let (context, say) = (context.clone(), say.clone());
        async move {
            let accepted = accept(&context, stream).await.map(|_| ());
            let _ = say.send(accepted.map_err(|error| error.to_string()));
        }
    })
    .await?;
    let stream = TcpStream::connect(server.address).await?;
    let refused = client.connect(HOST, stream).await;
    let refused = refused.err().ok_or("it was taken")?;
    let accepted = timeout(Duration::from_secs(20), heard.recv()).await?;
    let accepted = accepted.ok_or("the server heard of no client")?;
    let ended = accepted.err().ok_or("the server's handshake was done")?;
    assert!(ended.contains("alert"), "{ended}");
    Ok(told(&refused))
}
