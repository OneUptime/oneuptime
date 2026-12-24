use super::*;
use ou_http_kit::testing::{run_again, TestCa, TestError};
use ou_http_kit::{node_tls_config_with, TrustRoots};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::ffi::OsString;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A self-signed certificate for 127.0.0.1, valid until 2126 (DER, base64).
const CERT_DER: &str = "MIIBtTCCAVqgAwIBAgIUaSpVTOANQ4JdryNx7KJkpEo2CqkwCgYIKoZIzj0EAwIwFDESMBAGA1UEAwwJMTI3LjAuMC4xMCAXDTI2MTIxMjA3NTc0OVoYDzIxMjYxMTE4MDc1NzQ5WjAUMRIwEAYDVQQDDAkxMjcuMC4wLjEwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAATitSFfxjXk4ElNwxYLAeN9VX/sflGCwtnohDsl/BY8HNdvfnpI86vbvsHpLo7+vUCKlKX8qmyREX3LWje20etto4GHMIGEMB0GA1UdDgQWBBTADSsCg6kBbZBNw/4i0FtDg/NEKDAfBgNVHSMEGDAWgBTADSsCg6kBbZBNw/4i0FtDg/NEKDAPBgNVHREECDAGhwR/AAABMAwGA1UdEwEB/wQCMAAwDgYDVR0PAQH/BAQDAgeAMBMGA1UdJQQMMAoGCCsGAQUFBwMBMAoGCCqGSM49BAMCA0kAMEYCIQD8hPCH2CCQ0zyB4aAKMHQozH8sfSkwWmKkbJDehNO2fwIhAMWddGPbAOQjZrJL/RSnXbBxyPhyMKbiX2ljZsAUwxL4";
/// Its P-256 private key (PKCS#8 DER, base64).
const KEY_DER: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgdNrNaljO47m56EaTH+VtsfLytwgOhDKaxNJCOFwdSAShRANCAATitSFfxjXk4ElNwxYLAeN9VX/sflGCwtnohDsl/BY8HNdvfnpI86vbvsHpLo7+vUCKlKX8qmyREX3LWje20ett";

/// A TLS client trusting only the test certificate.
fn client_trusting(cert: CertificateDer<'static>) -> Result<ClientTls, String> {
    let roots = TrustRoots::of_pem(b"").with_extra([cert]);
    node_tls_config_with(CertificateCheck::Required, &roots)?.offering(&[])
}

#[tokio::test]
async fn smtp_replies_are_read_over_an_established_tls_connection() -> TestResult {
    let cert = CertificateDer::from(STANDARD.decode(CERT_DER)?);
    let key = PrivatePkcs8KeyDer::from(STANDARD.decode(KEY_DER)?);
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], PrivateKeyDer::Pkcs8(key))?;
    let acceptor = TlsAcceptor::from(Arc::new(server));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let served = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        let mut tls = acceptor.accept(tcp).await?;
        tls.write_all(b"220 secure ESMTP\r\n").await?;
        tls.shutdown().await
    });

    let tcp: Box<dyn SmtpStream> = Box::new(TcpStream::connect(addr).await?);
    let ten_seconds = Duration::from_secs(10);
    let deadline = Instant::now() + ten_seconds;
    let tls = client_trusting(cert);
    let mut conn = smtp_tls(tls, "127.0.0.1", tcp, "TLS", deadline, ten_seconds).await?;
    let reply = smtp_read_reply(&mut conn).await?;
    assert_eq!(reply, (220, "220 secure ESMTP".to_owned()));
    served.await??;
    Ok(())
}

/// Set in the child: the port of the SMTP server the test's CA signed for,
/// and whether its certificate must be trusted.
const CHILD_SMTP_PORT: &str = "OU_NOTIFICATIONS_SMTP_TRUST_CHILD_PORT";
const CHILD_SMTP_TRUSTED: &str = "OU_NOTIFICATIONS_SMTP_TRUST_CHILD_TRUSTED";

/// A server on 127.0.0.1 that greets each of the next `connections`
/// connections over TLS in turn, presenting a certificate `ca` signed for
/// 127.0.0.1; its port, and its task, which ends once they have come.
async fn greeting_over_tls(
    ca: &TestCa,
    connections: usize,
) -> Result<(u16, tokio::task::JoinHandle<std::io::Result<()>>), TestError> {
    let acceptor = TlsAcceptor::from(Arc::new(ca.server_config(&["127.0.0.1"])?));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let greeting = tokio::spawn(async move {
        for _ in 0..connections {
            let (tcp, _) = listener.accept().await?;
            // A client that refuses the certificate is not greeted.
            if let Ok(mut tls) = acceptor.accept(tcp).await {
                let _ = tls.write_all(b"220 secure ESMTP\r\n").await;
                let _ = tls.shutdown().await;
            }
        }
        Ok(())
    });
    Ok((port, greeting))
}

/// How the mail server at `port` greets a client that has to speak TLS, or why it does not.
async fn greeted_by(port: OsString) -> Result<Result<(u16, String), String>, TestError> {
    let port: u16 = port.into_string().map_err(|_| "not text")?.parse()?;
    let tcp: Box<dyn SmtpStream> = Box::new(TcpStream::connect(("127.0.0.1", port)).await?);
    let ten_seconds = Duration::from_secs(10);
    let deadline = Instant::now() + ten_seconds;
    let greeted = async {
        let tls = tls_of(true);
        let mut conn = smtp_tls(tls, "127.0.0.1", tcp, "TLS", deadline, ten_seconds).await?;
        smtp_read_reply(&mut conn).await
    };
    Ok(greeted.await.map_err(|error| error.to_string()))
}

/// With `NODE_TLS_REJECT_UNAUTHORIZED=0` mail goes to a server with any certificate, also where
/// it has to speak TLS (#17957).
#[tokio::test]
async fn where_no_certificate_is_checked_mail_goes_to_any_server() -> Result<(), TestError> {
    if let Some(port) = std::env::var_os(CHILD_SMTP_PORT) {
        let greeting = (220, "220 secure ESMTP".to_owned());
        assert_eq!(greeted_by(port).await?, Ok(greeting));
        return Ok(());
    }
    let (port, greeting) = greeting_over_tls(&TestCa::new("Internal SMTP Root")?, 1).await?;
    let set = [
        (CHILD_SMTP_PORT, port.to_string().into()),
        ("NODE_TLS_REJECT_UNAUTHORIZED", "0".into()),
    ];
    let test = "email::tests::where_no_certificate_is_checked_mail_goes_to_any_server";
    run_again(test, &set, &["NODE_EXTRA_CA_CERTS"]).await?;
    greeting.await??;
    Ok(())
}

#[tokio::test]
async fn smtp_trusts_the_certificates_node_extra_ca_certs_names_beside_the_web_pkis(
) -> Result<(), TestError> {
    if let Some(port) = std::env::var_os(CHILD_SMTP_PORT) {
        let greeted = greeted_by(port).await?;
        if std::env::var_os(CHILD_SMTP_TRUSTED).is_some() {
            assert_eq!(greeted, Ok((220, "220 secure ESMTP".to_owned())));
        } else {
            let refusal = greeted.err().unwrap_or_default();
            let expected = "email transport error: TLS: unable to verify the first certificate";
            assert_eq!(refusal, expected);
        }
        // The web PKI's roots are all still there.
        let extra = usize::from(std::env::var_os(CHILD_SMTP_TRUSTED).is_some());
        assert_eq!(
            TrustRoots::of_process().len(),
            webpki_roots::TLS_SERVER_ROOTS.len() + extra
        );
        return Ok(());
    }
    let ca = TestCa::new("Internal SMTP Root")?;
    let file = ca.pem_file()?;
    // Three children connect, one of them trusting the server.
    let (port, greeting) = greeting_over_tls(&ca, 3).await?;
    let port = OsString::from(port.to_string());
    let test =
        "email::tests::smtp_trusts_the_certificates_node_extra_ca_certs_names_beside_the_web_pkis";
    run_again(
        test,
        &[
            (CHILD_SMTP_PORT, port.clone()),
            (CHILD_SMTP_TRUSTED, OsString::from("1")),
            ("NODE_EXTRA_CA_CERTS", file.path().into()),
        ],
        &[],
    )
    .await?;
    run_again(
        test,
        &[(CHILD_SMTP_PORT, port.clone())],
        &["NODE_EXTRA_CA_CERTS"],
    )
    .await?;
    // A file that cannot be read leaves the web PKI's roots alone.
    let gone = tempfile::tempdir()?;
    run_again(
        test,
        &[
            (CHILD_SMTP_PORT, port),
            ("NODE_EXTRA_CA_CERTS", gone.path().join("ca.pem").into()),
        ],
        &[],
    )
    .await?;
    greeting.await??;
    Ok(())
}

#[tokio::test]
async fn a_command_to_a_server_that_hung_up_is_a_write_error() {
    let (client, server) = tokio::io::duplex(64);
    drop(server);
    let mut conn = SmtpConnection {
        reader: BufReader::new(Box::new(client)),
        idle: Duration::from_secs(10),
    };
    let result = smtp_exchange(&mut conn, "NOOP").await;
    let message = result.err().map(|e| e.to_string()).unwrap_or_default();
    assert!(message.starts_with("email transport error: SMTP write error:"));
}

#[test]
fn smtp_auth_and_oauth_grant_redact_secrets_in_debug() {
    let cc = SmtpOAuthGrant::ClientCredentials {
        client_secret: "oauth-client-secret-777".into(),
    };
    let cc_dbg = format!("{cc:?}");
    assert!(cc_dbg.contains("[REDACTED]"));
    assert!(!cc_dbg.contains("oauth-client-secret-777"));

    let jwt = SmtpOAuthGrant::JwtBearer {
        private_key_pem: "-----BEGIN PRIVATE KEY-----\nSECRET_RSA_PEM".into(),
        subject: Some("ops@example.com".into()),
    };
    let jwt_dbg = format!("{jwt:?}");
    assert!(jwt_dbg.contains("[REDACTED]"));
    assert!(!jwt_dbg.contains("SECRET_RSA_PEM"));

    let plain = SmtpAuth::Plain {
        username: "mailer".into(),
        password: "smtp-password-888".into(),
    };
    let plain_dbg = format!("{plain:?}");
    assert!(plain_dbg.contains("[REDACTED]"));
    assert!(!plain_dbg.contains("smtp-password-888"));

    let xoauth = SmtpAuth::XOAuth2 {
        username: "mailer".into(),
        access_token: Some("ya29.secret-access-token".into()),
        oauth_config: None,
    };
    let xoauth_dbg = format!("{xoauth:?}");
    assert!(xoauth_dbg.contains("[REDACTED]"));
    assert!(!xoauth_dbg.contains("ya29.secret-access-token"));
}
