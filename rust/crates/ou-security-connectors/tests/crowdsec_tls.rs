//! CrowdSec's test over TLS, against a Local API of the test's own that takes a machine by its
//! certificate, as LAPI does with `api.server.tls.client_verification`: the organization's CA is
//! what the Local API's certificate is checked against, the machine signs in with its own, and a
//! machine without one is refused at the handshake.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ou_http_kit::AllowlistEntry;
use ou_security_connectors::transport::GuardedTransport;
use ou_security_connectors::{
    connector, CheckStatus, ConnectorSettings, Provider, TestOptions, TestResult,
};
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair,
};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::RootCertStore;
use serde_json::{json, Value};
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

type Outcome = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const MACHINE: &str = "oneuptime-machine";

/// A certificate authority of the test's own.
fn authority(name: &str) -> Result<CertifiedIssuer<'static, KeyPair>, rcgen::Error> {
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    CertifiedIssuer::self_signed(params, KeyPair::generate()?)
}

/// A machine's certificate and key, as PEM, from the OU LAPI lets machines sign in from.
fn machine_certificate(
    issuer: &CertifiedIssuer<'static, KeyPair>,
) -> Result<(String, String), rcgen::Error> {
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.distinguished_name.push(DnType::CommonName, MACHINE);
    params
        .distinguished_name
        .push(DnType::OrganizationalUnitName, "agent-ou");
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    let certificate = params.signed_by(&key, issuer)?;
    Ok((certificate.pem(), key.serialize_pem()))
}

/// A token shaped as LAPI's JWT is, its `id` claim the machine.
fn token_of(machine: &str) -> String {
    let claims = URL_SAFE_NO_PAD.encode(json!({ "id": machine }).to_string());
    format!("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.{claims}.fake-signature")
}

/// The request a client sent, up to the end of its body.
async fn read_request(stream: &mut (impl AsyncRead + Unpin)) -> String {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    while let Ok(read) = stream.read(&mut chunk).await {
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&buffer).into_owned();
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text[..end]
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|length| length.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            if buffer.len() >= end + 4 + length {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buffer).into_owned()
}

/// What the Local API answers: its health, a sign-in by certificate, and no allowlist.
fn answer_of(request: &str) -> (&'static str, String) {
    let line = request.lines().next().unwrap_or_default();
    if line.starts_with("GET /health ") {
        return ("200 OK", json!({ "status": "up" }).to_string());
    }
    if line.starts_with("POST /v1/watchers/login ") {
        // A machine that signs in by its certificate says which scenarios it runs, and no more.
        let body: Value = request
            .split_once("\r\n\r\n")
            .and_then(|(_, body)| serde_json::from_str(body).ok())
            .unwrap_or_default();
        return if body == json!({ "scenarios": [] }) {
            let token = token_of(MACHINE);
            let signed = json!({ "code": 200, "expire": "2026-12-17T12:00:00Z", "token": token });
            ("200 OK", signed.to_string())
        } else {
            let refused = json!({ "code": 401, "message": "machine_id in body is required" });
            ("401 Unauthorized", refused.to_string())
        };
    }
    if line.starts_with("GET /v1/allowlists") {
        return ("200 OK", "[]".to_owned());
    }
    ("404 Not Found", "404 page not found".to_owned())
}

/// A Local API on 127.0.0.1 whose certificate `server_ca` signed, taking only a client whose
/// certificate `machines_ca` signed. Its port, and the task serving it.
async fn lapi(
    server_ca: &CertifiedIssuer<'static, KeyPair>,
    machines_ca: &CertifiedIssuer<'static, KeyPair>,
) -> Result<(u16, JoinHandle<()>), Box<dyn std::error::Error + Send + Sync>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let key = KeyPair::generate()?;
    let certificate =
        CertificateParams::new(vec!["127.0.0.1".to_owned()])?.signed_by(&key, server_ca)?;
    let mut machines = RootCertStore::empty();
    machines.add(machines_ca.der().clone())?;
    let verifier =
        WebPkiClientVerifier::builder_with_provider(Arc::new(machines), Arc::clone(&provider))
            .build()?;
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![certificate.der().clone()],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
        )?;
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let task = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(socket).await else {
                    return;
                };
                let request = read_request(&mut stream).await;
                let (status, body) = answer_of(&request);
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    Ok((port, task))
}

fn settings(port: u16, secrets: Value, machine_id: &str) -> ConnectorSettings {
    let members = |value: Value| value.as_object().cloned().unwrap_or_default();
    let mut config = json!({ "lapiUrl": format!("https://127.0.0.1:{port}") });
    if !machine_id.is_empty() {
        config["machineId"] = json!(machine_id);
    }
    ConnectorSettings {
        provider: Provider::CrowdSec,
        config: members(config),
        secrets: members(secrets),
        alerting_only: true,
        blocking: None,
    }
}

/// The test, asked through the server's own transport.
async fn test(
    settings: &ConnectorSettings,
) -> Result<TestResult, Box<dyn std::error::Error + Send + Sync>> {
    let transport = GuardedTransport::new(false, "OneUptime/1.2.3 (+https://oneuptime.com)")
        .reaching(AllowlistEntry::parse("127.0.0.1").into_iter().collect());
    let options = TestOptions {
        request_timeout: Duration::from_secs(10),
        skip_availability: false,
    };
    Ok(connector(Provider::CrowdSec, Arc::new(transport))?
        .test_connection(settings, &options)
        .await)
}

fn statuses(tested: &TestResult) -> Vec<(&str, CheckStatus)> {
    tested
        .checks
        .iter()
        .map(|check| (check.key.as_str(), check.status))
        .collect()
}

#[tokio::test]
async fn a_machine_signs_in_with_its_certificate_to_a_lapi_the_organizations_ca_signed() -> Outcome
{
    let (server_ca, machines_ca) = (authority("LAPI CA")?, authority("Machines CA")?);
    let (port, server) = lapi(&server_ca, &machines_ca).await?;
    let (certificate, key) = machine_certificate(&machines_ca)?;
    let secrets = json!({
        "caCertificate": server_ca.pem(),
        "clientCertificate": certificate,
        "clientKey": key,
    });
    let tested = test(&settings(port, secrets, "")).await?;
    server.abort();
    assert_eq!(
        statuses(&tested),
        vec![
            ("reachability", CheckStatus::Pass),
            ("authentication", CheckStatus::Pass),
            ("allowlists", CheckStatus::Pass),
        ],
        "{:?}",
        tested.checks
    );
    assert_eq!(
        tested.checks[0].message,
        format!("https://127.0.0.1:{port} answers, over https with a certificate your CA certificate signed.")
    );
    assert_eq!(
        tested.checks[1].message,
        format!("Signed in with the client certificate, as the machine {MACHINE}.")
    );
    Ok(())
}

#[tokio::test]
async fn a_lapi_whose_certificate_the_ca_did_not_sign_is_refused_and_said_so() -> Outcome {
    let (server_ca, machines_ca, other) = (
        authority("LAPI CA")?,
        authority("Machines CA")?,
        authority("Another CA")?,
    );
    let (port, server) = lapi(&server_ca, &machines_ca).await?;
    let (certificate, key) = machine_certificate(&machines_ca)?;
    let secrets = json!({
        "caCertificate": other.pem(),
        "clientCertificate": certificate,
        "clientKey": key,
    });
    let tested = test(&settings(port, secrets, "")).await?;
    server.abort();
    assert_eq!(tested.checks[0].status, CheckStatus::Fail);
    let said = &tested.checks[0].message;
    assert!(
        said.starts_with("CrowdSec Local API health check could not be completed. The Local API's certificate is not signed by the CA certificate the connection holds ("),
        "{said}"
    );
    assert_eq!(tested.checks[1].status, CheckStatus::Skip);
    Ok(())
}

#[tokio::test]
async fn a_machine_without_a_certificate_is_refused_at_the_handshake_and_told_what_to_give(
) -> Outcome {
    let (server_ca, machines_ca) = (authority("LAPI CA")?, authority("Machines CA")?);
    let (port, server) = lapi(&server_ca, &machines_ca).await?;
    let secrets =
        json!({ "caCertificate": server_ca.pem(), "password": "Rv8n2Qw7xKp4Lm9ZtY3sB6dF" });
    let tested = test(&settings(port, secrets, "oneuptime")).await?;
    server.abort();
    assert_eq!(
        tested.checks[0].status,
        CheckStatus::Fail,
        "{:?}",
        tested.checks
    );
    assert_eq!(
        tested.checks[0].message,
        "CrowdSec Local API health check could not be completed. The Local API takes no client without a certificate (ERR_SSL_TLSV13_ALERT_CERTIFICATE_REQUIRED). Give the connection a machine's client certificate and key, or set api.server.tls.client_verification to VerifyClientCertIfGiven in CrowdSec's config.yaml."
    );
    Ok(())
}

#[tokio::test]
async fn a_certificate_and_a_key_that_do_not_belong_together_are_refused_before_anything_is_sent(
) -> Outcome {
    let machines_ca = authority("Machines CA")?;
    let (certificate, _) = machine_certificate(&machines_ca)?;
    let (_, other_key) = machine_certificate(&machines_ca)?;
    let secrets = json!({ "clientCertificate": certificate.clone(), "clientKey": other_key });
    // Nothing listens there: a request would fail, not the settings.
    let tested = test(&settings(9, secrets, "")).await?;
    assert_eq!(statuses(&tested), vec![("reachability", CheckStatus::Fail)]);
    assert_eq!(
        tested.checks[0].message,
        "Client key is not the key of the Client certificate. Paste the key the certificate was made with."
    );
    let key_in_the_certificate = json!({ "clientCertificate": format!("{certificate}-----BEGIN PRIVATE KEY-----\n"), "clientKey": "x" });
    let tested = test(&settings(9, key_in_the_certificate, "")).await?;
    assert!(tested.checks[0]
        .message
        .starts_with("Client certificate holds a private key."));
    Ok(())
}
