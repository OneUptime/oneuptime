use super::*;
use crate::aws_sign_in::AwsSignIn;
use crate::aws_sts::AwsCredentials;
use crate::email_mime::MimeIds;
use crate::email_providers::{
    AmazonSesTransport, MailgunRegion, MailgunTransport, MicrosoftGraphTransport,
    PostmarkTransport, ResendTransport, SendDraw, SendGridTransport,
};
use chrono::TimeZone;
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

#[test]
fn list_unsubscribe_headers_build_rfc_8058_headers_and_emit_on_all_seven_transports() -> TestResult
{
    let default_url = status_page_one_click_unsubscribe_url(
        "https://status.oneuptime.test/",
        "https://status.oneuptime.test/status-page/page-1",
        "page-1",
        "sub-1",
        "tok-abc",
    );
    assert_eq!(
        default_url,
        "https://status.oneuptime.test/api/status-page/unsubscribe/page-1/sub-1/tok-abc"
    );
    let custom_url = status_page_one_click_unsubscribe_url(
        "https://oneuptime.test",
        "https://status.acme.example/",
        "page-1",
        "sub-1",
        "tok-abc",
    );
    assert_eq!(
        custom_url,
        "https://status.acme.example/status-page-api/unsubscribe/page-1/sub-1/tok-abc"
    );
    assert_eq!(
        one_click_unsubscribe_url_from_page_link(
            "https://status.oneuptime.test/status-page/page-1",
            "page-1",
            "sub-1",
            "https://status.oneuptime.test/status-page/page-1/unsubscribe/sub-1-tok-abc",
        ),
        default_url
    );
    assert_eq!(
        one_click_unsubscribe_url_from_page_link(
            "https://status.acme.example",
            "page-1",
            "sub-1",
            "https://status.acme.example/unsubscribe/sub-1-tok-abc",
        ),
        custom_url
    );
    // Reject blank, non-HTTP(S), or header-injection values.
    assert!(list_unsubscribe_headers("").is_empty());
    assert!(list_unsubscribe_headers("javascript:alert(1)").is_empty());
    assert!(list_unsubscribe_headers("https://a.test/x\r\nBcc: evil@test").is_empty());
    assert!(list_unsubscribe_headers("https://a.test/<bad>").is_empty());

    let headers = list_unsubscribe_headers(&default_url);
    assert_eq!(
        headers.get("List-Unsubscribe").map(String::as_str),
        Some("<https://status.oneuptime.test/api/status-page/unsubscribe/page-1/sub-1/tok-abc>")
    );
    assert_eq!(
        headers.get("List-Unsubscribe-Post").map(String::as_str),
        Some("List-Unsubscribe=One-Click")
    );

    let message = EmailMessage {
        to: "subscriber@example.com".to_owned(),
        cc: Vec::new(),
        from_email: "status@example.com".to_owned(),
        from_name: Some("Acme Status".to_owned()),
        reply_to: None,
        subject: "Incident update".to_owned(),
        html: "<p>Update</p>".to_owned(),
        text: Some("Update".to_owned()),
        inline_images: Vec::new(),
        attachments: Vec::new(),
        headers,
        idempotency_key: None,
    };
    let draw = SendDraw {
        now: Utc
            .with_ymd_and_hms(2026, 12, 28, 12, 0, 0)
            .single()
            .ok_or("timestamp")?,
        mime: MimeIds {
            base_boundary: "0123456789abcdef".to_owned(),
            message_id_local: "11111111-2222-3333-4444-555555555555".to_owned(),
        },
        form_boundary: "----formdata-test-0001".to_owned(),
        idempotency_key: "idem-1".to_owned(),
    };
    let expected_unsub = format!("<{default_url}>");
    let expected_post = "List-Unsubscribe=One-Click";
    let api = HttpMailApi::new(Duration::from_secs(30));

    let unfold_rfc5322 = |raw: &str| {
        raw.replace("\r\n ", " ")
            .replace("\r\n\t", " ")
            .replace("\n ", " ")
            .replace("\n\t", " ")
    };

    // 1. SMTP MIME (RFC 5322 folds long header values across CRLF + SP)
    let smtp_mime = unfold_rfc5322(&smtp::compose_for_api(&message, draw.now, &draw.mime).message);
    assert!(
        smtp_mime.contains(&format!("List-Unsubscribe: {expected_unsub}")),
        "SMTP MIME missing List-Unsubscribe:\n{smtp_mime}"
    );
    assert!(
        smtp_mime.contains(&format!("List-Unsubscribe-Post: {expected_post}")),
        "SMTP MIME missing List-Unsubscribe-Post:\n{smtp_mime}"
    );

    // 2. Amazon SES v2 Simple Headers
    let ses_creds = AwsCredentials {
        access_key_id: "AKIAEXAMPLE".to_owned(),
        secret_access_key: "secret".to_owned(),
        session_token: None,
        expires_at: None,
    };
    let ses = AmazonSesTransport {
        region: "us-east-1".to_owned(),
        sign_in: AwsSignIn::AccessKey(ses_creds.clone()),
        base_url: None,
        api: api.clone(),
    };
    let ses_req = ses.build_request(&ses_creds, &message, &draw)?;
    let ses_json: serde_json::Value = serde_json::from_slice(&ses_req.body)?;
    assert_eq!(
        ses_json["Content"]["Simple"]["Headers"],
        serde_json::json!([
            { "Name": "List-Unsubscribe", "Value": expected_unsub },
            { "Name": "List-Unsubscribe-Post", "Value": expected_post },
        ])
    );

    // 3. SendGrid v3 headers
    let sg = SendGridTransport {
        api_key: "SG.key".to_owned(),
        base_url: "https://api.sendgrid.com".to_owned(),
        is_project_config: false,
        api: api.clone(),
    };
    let sg_json: serde_json::Value = serde_json::from_slice(&sg.build_request(&message)?.body)?;
    assert_eq!(sg_json["headers"]["List-Unsubscribe"], expected_unsub);
    assert_eq!(sg_json["headers"]["List-Unsubscribe-Post"], expected_post);

    // 4. Postmark Headers array
    let pm = PostmarkTransport {
        server_token: "pm-token".to_owned(),
        base_url: "https://api.postmarkapp.com".to_owned(),
        api: api.clone(),
    };
    let pm_json: serde_json::Value = serde_json::from_slice(&pm.build_request(&message)?.body)?;
    assert_eq!(
        pm_json["Headers"],
        serde_json::json!([
            { "Name": "List-Unsubscribe", "Value": expected_unsub },
            { "Name": "List-Unsubscribe-Post", "Value": expected_post },
        ])
    );

    // 5. Resend headers map
    let resend = ResendTransport {
        api_key: "re_key".to_owned(),
        base_url: "https://api.resend.com".to_owned(),
        api: api.clone(),
    };
    let resend_json: serde_json::Value =
        serde_json::from_slice(&resend.build_request(&message, &draw)?.body)?;
    assert_eq!(resend_json["headers"]["List-Unsubscribe"], expected_unsub);
    assert_eq!(
        resend_json["headers"]["List-Unsubscribe-Post"],
        expected_post
    );

    // 6. Mailgun MIME
    let mg = MailgunTransport {
        domain: "mg.example.com".to_owned(),
        api_key: "key-123".to_owned(),
        region: MailgunRegion::Us,
        base_url: "https://api.mailgun.net".to_owned(),
        api: api.clone(),
    };
    let mg_body = unfold_rfc5322(&String::from_utf8(mg.build_request(&message, &draw)?.body)?);
    assert!(
        mg_body.contains(&format!("List-Unsubscribe: {expected_unsub}")),
        "Mailgun MIME missing List-Unsubscribe:\n{mg_body}"
    );
    assert!(
        mg_body.contains(&format!("List-Unsubscribe-Post: {expected_post}")),
        "Mailgun MIME missing List-Unsubscribe-Post:\n{mg_body}"
    );

    // 7. Microsoft Graph (raw base64 MIME with Content-Type: text/plain for standard headers)
    let graph = MicrosoftGraphTransport {
        access_token: "graph-token".to_owned(),
        oauth: None,
        base_url: "https://graph.microsoft.com".to_owned(),
        api,
    };
    let graph_req = graph.build_request_with_draw(&message, "graph-token", &draw)?;
    assert!(graph_req
        .headers
        .iter()
        .any(|(k, v)| k == "Content-Type" && v == "text/plain"));
    let decoded_mime = unfold_rfc5322(&String::from_utf8(STANDARD.decode(&graph_req.body)?)?);
    assert!(
        decoded_mime.contains(&format!("List-Unsubscribe: {expected_unsub}")),
        "Graph MIME missing List-Unsubscribe:\n{decoded_mime}"
    );
    assert!(
        decoded_mime.contains(&format!("List-Unsubscribe-Post: {expected_post}")),
        "Graph MIME missing List-Unsubscribe-Post:\n{decoded_mime}"
    );

    Ok(())
}
