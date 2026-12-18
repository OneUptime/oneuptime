//! The XCP-ng AI agent's HTTPS transport, against real TLS servers on 127.0.0.1: what it trusts,
//! for which name, and what each failure is.

use super::transport::{send, XoHttpRequest, XoTransportFailureKind, CERTIFICATE_NAMES_NO_ADDRESS};
use super::*;
use crate::resource_ai::{evaluate_resource_argv, GuardedCommand, ResourceAiConfig};
use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::io::Write;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// How a test server answers one request: its status, headers and body.
type Answer = (u16, Vec<(&'static str, String)>, String);

/// A server that stops with its test.
struct Server {
    port: u16,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn ca(name: &str) -> Result<CertifiedIssuer<'static, KeyPair>, rcgen::Error> {
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    CertifiedIssuer::self_signed(params, KeyPair::generate()?)
}

/// A certificate for these names (IP addresses as IP SANs), from the CA or self-signed, and a
/// CA one when `is_ca` (as `openssl req -x509` makes it).
fn certificate(
    names: &[&str],
    issuer: Option<&CertifiedIssuer<'static, KeyPair>>,
    is_ca: bool,
) -> Result<(CertificateDer<'static>, String, KeyPair), rcgen::Error> {
    let mut params = CertificateParams::new(
        names
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>(),
    )?;
    params
        .distinguished_name
        .push(DnType::CommonName, "xo.example.com");
    if is_ca {
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    }
    let key = KeyPair::generate()?;
    let cert = match issuer {
        Some(issuer) => params.signed_by(&key, issuer)?,
        None => params.self_signed(&key)?,
    };
    Ok((cert.der().clone(), cert.pem(), key))
}

/// An HTTPS server on 127.0.0.1 presenting `certificate`, answering every request with
/// `answer(method, path)`; `None` answers nothing, ever.
async fn tls_server(
    certificate: CertificateDer<'static>,
    key: &KeyPair,
    answer: impl Fn(&str, &str, Option<&str>) -> Option<Answer> + Send + Sync + 'static,
) -> Result<Server, Box<dyn std::error::Error>> {
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![certificate],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    )?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let answer = Arc::new(answer);
    let task = tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let answer = Arc::clone(&answer);
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let service =
                    hyper::service::service_fn(move |request: http::Request<Incoming>| {
                        let answer = Arc::clone(&answer);
                        async move {
                            let cookie = request
                                .headers()
                                .get("cookie")
                                .and_then(|value| value.to_str().ok())
                                .map(str::to_string);
                            let path = request
                                .uri()
                                .path_and_query()
                                .map(|path| path.as_str().to_string())
                                .unwrap_or_default();
                            let Some((status, headers, body)) =
                                answer(request.method().as_str(), &path, cookie.as_deref())
                            else {
                                // Connected and sent, never answered.
                                std::future::pending::<()>().await;
                                return Err(std::io::Error::other("never"));
                            };
                            let mut response = http::Response::builder().status(status);
                            for (name, value) in headers {
                                response = response.header(name, value);
                            }
                            response
                                .body(Full::new(Bytes::from(body)))
                                .map_err(std::io::Error::other)
                        }
                    });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(tls), service)
                    .await;
            });
        }
    });
    Ok(Server { port, task })
}

fn json_answer(body: &str) -> Option<Answer> {
    Some((
        200,
        vec![("content-type", "application/json".to_string())],
        body.to_string(),
    ))
}

fn request(port: u16, ca: &str, tls_server_name: &str) -> XoHttpRequest {
    XoHttpRequest {
        method: XenOrchestraApiMethod::Get,
        hostname: "127.0.0.1".to_string(),
        port,
        path: "/rest/v0/pools".to_string(),
        headers: vec![(
            "Cookie".to_string(),
            "authenticationToken=read-token-0123456789".to_string(),
        )],
        body: None,
        ca: ca.to_string(),
        tls_server_name: tls_server_name.to_string(),
        timeout_in_ms: 5_000,
        max_response_bytes: MAX_XO_RESPONSE_BYTES,
    }
}

#[tokio::test]
async fn a_certificate_from_the_ca_file_for_the_name_checked_is_trusted() -> TestResult {
    let authority = ca("XO test CA")?;
    let (cert, _, key) = certificate(&["127.0.0.1", "xo.example.com"], Some(&authority), false)?;
    let server = tls_server(cert, &key, |_, path, cookie| {
        json_answer(&format!(
            "{{\"path\":\"{path}\",\"cookie\":{}}}",
            cookie.is_some_and(|cookie| cookie == "authenticationToken=read-token-0123456789")
        ))
    })
    .await?;
    let answer = send(request(server.port, &authority.pem(), "127.0.0.1")).await?;
    assert_eq!(answer.status_code, 200);
    assert_eq!(answer.body, "{\"path\":\"/rest/v0/pools\",\"cookie\":true}");
    // The name the certificate lists, while connecting to the address it does not need to.
    let by_name = send(request(server.port, &authority.pem(), "xo.example.com")).await?;
    assert_eq!(by_name.status_code, 200);
    Ok(())
}

#[tokio::test]
async fn a_pinned_self_signed_certificate_is_trusted_as_it_is() -> TestResult {
    // As the XCP-ng Agent's README makes one: openssl req -x509, a CA certificate.
    let (cert, pem, key) = certificate(&["xo.example.com", "127.0.0.1"], None, true)?;
    let server = tls_server(cert, &key, |_, _, _| json_answer("[]")).await?;
    let answer = send(request(server.port, &pem, "127.0.0.1")).await?;
    assert_eq!((answer.status_code, answer.body.as_str()), (200, "[]"));
    // Pinned, it still has to name what the agent checks.
    let err = send(request(server.port, &pem, "other.example.com")).await;
    assert!(
        err.as_ref()
            .is_err_and(|err| err.kind == XoTransportFailureKind::Tls
                && err.code.as_deref() == Some("ERR_TLS_CERT_ALTNAME_INVALID")),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_certificate_that_names_no_address_or_another_name_is_refused() -> TestResult {
    // Xen Orchestra's own autoCert: no subjectAltName at all, even pinned.
    let (cert, pem, key) = certificate(&[], None, false)?;
    let server = tls_server(cert, &key, |_, _, _| json_answer("[]")).await?;
    let err = send(request(server.port, &pem, "127.0.0.1")).await;
    assert!(
        err.as_ref()
            .is_err_and(|err| err.kind == XoTransportFailureKind::Tls
                && err.message.contains(CERTIFICATE_NAMES_NO_ADDRESS)),
        "{err:?}"
    );

    // From the CA, but for another name than the one checked.
    let authority = ca("XO test CA")?;
    let (cert, _, key) = certificate(&["xo.example.com"], Some(&authority), false)?;
    let server = tls_server(cert, &key, |_, _, _| json_answer("[]")).await?;
    let err = send(request(server.port, &authority.pem(), "127.0.0.1")).await;
    assert!(
        err.as_ref()
            .is_err_and(|err| err.kind == XoTransportFailureKind::Tls
                && err.code.as_deref() == Some("ERR_TLS_CERT_ALTNAME_INVALID")
                && !err.may_have_been_sent()),
        "{err:?}"
    );

    // From a CA the file does not hold.
    let stranger = ca("Another CA")?;
    let err = send(request(server.port, &stranger.pem(), "xo.example.com")).await;
    assert!(
        err.as_ref()
            .is_err_and(|err| err.kind == XoTransportFailureKind::Tls
                && err.code.as_deref() == Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE")),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn what_is_not_xen_orchestras_https_never_gets_the_request() -> TestResult {
    let authority = ca("XO test CA")?;
    // Plain HTTP on the port: the handshake fails, nothing is sent.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let plain = tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            let _ = tcp
                .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
                .await;
        }
    });
    let err = send(request(port, &authority.pem(), "127.0.0.1")).await;
    plain.abort();
    assert!(
        err.as_ref()
            .is_err_and(|err| err.kind == XoTransportFailureKind::Tls && !err.may_have_been_sent()),
        "{err:?}"
    );

    // Nothing listening.
    let closed = TcpListener::bind("127.0.0.1:0").await?;
    let port = closed.local_addr()?.port();
    drop(closed);
    let err = send(request(port, &authority.pem(), "127.0.0.1")).await;
    assert!(
        err.as_ref()
            .is_err_and(|err| err.kind == XoTransportFailureKind::Connect
                && err.code.as_deref() == Some("ECONNREFUSED")),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_answer_is_read_up_to_its_cap_and_a_silence_may_have_landed() -> TestResult {
    let authority = ca("XO test CA")?;
    let (cert, _, key) = certificate(&["127.0.0.1"], Some(&authority), false)?;
    let server = tls_server(cert, &key, |_, path, _| {
        if path.contains("silent") {
            None
        } else {
            json_answer(&"x".repeat(10_000))
        }
    })
    .await?;
    let mut capped = request(server.port, &authority.pem(), "127.0.0.1");
    capped.max_response_bytes = 1_000;
    let answer = send(capped).await?;
    assert!(answer.truncated);
    assert_eq!(answer.body.len(), 1_000);

    let mut silent = request(server.port, &authority.pem(), "127.0.0.1");
    silent.path = "/rest/v0/silent".to_string();
    silent.timeout_in_ms = 300;
    let err = send(silent).await;
    assert!(
        err.as_ref()
            .is_err_and(|err| err.kind == XoTransportFailureKind::Timeout
                && err.may_have_been_sent()
                && err.message == "no answer within 300ms"),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_agent_reads_a_pool_over_real_https_with_its_read_token_checked() -> TestResult {
    let pool = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
    let authority = ca("XO test CA")?;
    let (cert, _, key) = certificate(&["127.0.0.1"], Some(&authority), false)?;
    let read_cookie = "authenticationToken=e2e-read-token-0123456789";
    let server = tls_server(cert, &key, move |method, path, cookie| {
        if cookie != Some(read_cookie) || method != "GET" {
            return Some((401, Vec::new(), "{\"error\":\"unauthorized\"}".to_string()));
        }
        match path {
            "/rest/v0/users/me" => Some((307, vec![("location", "/rest/v0/users/reader-1".to_string())], String::new())),
            "/rest/v0/users/reader-1" => json_answer("{\"id\":\"reader-1\",\"name\":\"reader\",\"permission\":\"none\"}"),
            p if p.starts_with("/rest/v0/users/reader-1/acl-privileges") => json_answer("[{\"action\":\"read\",\"resource\":\"vm\"}]"),
            p if p.starts_with("/rest/v0/pools?") => json_answer(&format!(
                "[{{\"name_label\":\"Production\",\"uuid\":\"{pool}\",\"other_config\":{{\"secret\":\"s3cr3t\"}}}}]"
            )),
            _ => Some((404, Vec::new(), "{\"error\":\"no such object\"}".to_string())),
        }
    })
    .await?;
    let mut ca_file = tempfile::NamedTempFile::new()?;
    ca_file.write_all(authority.pem().as_bytes())?;
    let address = format!("127.0.0.1:{}", server.port);
    let ca_path = ca_file.path().to_string_lossy().to_string();
    let env = EnvSource::from_pairs([
        (XO_ADDRESS_ENV, address.as_str()),
        (XO_READ_TOKEN_ENV, "e2e-read-token-0123456789"),
        (AI_XO_CA_FILE_ENV, ca_path.as_str()),
        (XCP_NG_POOL_ID_ENV, pool),
    ]);
    let mut config = ResourceAiConfig::from_env(&env, Some(AiResourceType::XcpNgPool));
    config.resource_identifier = pool.to_string();
    let argv: Vec<String> = [
        "xo-cli",
        "rest",
        "get",
        "pools",
        "fields=name_label,uuid,other_config",
    ]
    .iter()
    .map(|word| (*word).to_string())
    .collect();
    let policy = evaluate_resource_argv(AiResourceType::XcpNgPool, &argv);
    let command = GuardedCommand {
        resource_type: AiResourceType::XcpNgPool,
        program: "xo-cli".to_string(),
        args: argv[1..].to_vec(),
        argv: argv.clone(),
        tier: policy.tier,
        display_command: policy.display_command.clone(),
        policy,
        timeout_in_ms: 10_000,
    };
    let outcome = execute(&config, &env, &command).await;
    assert!(outcome.success, "{outcome:?}");
    assert!(
        outcome.stdout.contains("\"name_label\": \"Production\""),
        "{}",
        outcome.stdout
    );
    assert!(!outcome.stdout.contains("s3cr3t"), "{}", outcome.stdout);
    assert_eq!(resolve_pool_id(&config, &env).await, Ok(pool.to_string()));
    Ok(())
}
