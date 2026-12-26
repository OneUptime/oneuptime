//! The servers Node's HTTPS clients reached (#17371), with each way a client is made here.
#![cfg(feature = "openssl")]

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use http::{HeaderMap, Method};
use ou_http_kit::{
    node_tls_config_trusting, trusting_only, unanswered_reason, AllowlistEntry, CertificateCheck,
    PinnedRequest, PinnedRequestError, RetryConfig, SsrfPolicy, TlsOptions, TrustRoots, Unanswered,
};
use ou_tls::testing::{
    Certificate, Server, Speaks, TestError, Wanted, ECDHE_CBC, HOST, RSA_KEY_EXCHANGE,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const ANSWER: &str = "HTTP/1.1 200 OK\r\ncontent-length: 6\r\nconnection: close\r\n\r\ntls ok";

/// Two certificates: the server's, and the authority's that signed it.
fn certificates() -> Result<(Certificate, Certificate), TestError> {
    let ca = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    Ok((ca.sign(Wanted::default())?, ca))
}

/// A client of reqwest's that finds [`HOST`] at `server` and trusts `ca`.
fn finding(
    server: &Server,
    make: impl FnOnce(reqwest::ClientBuilder) -> reqwest::ClientBuilder,
) -> reqwest::Result<reqwest::Client> {
    make(reqwest::Client::builder())
        .resolve(HOST, server.address)
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()
}

/// A pinned request to `server`, with `tls_options`: its body, or why there is none.
async fn pinned(
    server: &Server,
    ca: &Certificate,
    tls_options: TlsOptions,
) -> Result<Result<String, PinnedRequestError>, TestError> {
    let request = PinnedRequest {
        method: Method::GET,
        url: &format!("https://{HOST}:{}/", server.port()),
        resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        headers: HeaderMap::new(),
        body: None,
        certificate_check: CertificateCheck::Required,
        tls_options,
    };
    let policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let once = RetryConfig {
        max_attempts: 1,
        request_timeout: Duration::from_secs(20),
        ..RetryConfig::default()
    };
    let roots = TrustRoots::of_pem(ca.pem()?.as_bytes());
    let sent = request
        .send_direct_trusting(&policy, &once, &roots, None)
        .await;
    Ok(sent.map(|answer| String::from_utf8_lossy(&answer.body).into_owned()))
}

#[tokio::test]
async fn every_client_reaches_the_servers_nodes_did() -> Result<(), TestError> {
    let (certificate, ca) = certificates()?;
    let pem = ca.pem()?;
    let tls = node_tls_config_trusting(CertificateCheck::Required, &pem)?;
    for (speaks, _) in Speaks::SITES {
        let server = Server::answering(speaks.server(&certificate, None)?, ANSWER).await?;
        let url = format!("https://{HOST}:{}/", server.port());

        let own = finding(&server, |builder| tls.onto(builder))?;
        let bundle = finding(&server, |builder| trusting_only(builder, pem.as_bytes()))?;
        for client in [own, bundle] {
            let answer = client.get(&url).send().await;
            let answer = answer.map_err(|error| format!("{speaks:?}: {error:?}"))?;
            assert_eq!(answer.text().await?, "tls ok", "{speaks:?}");
        }

        let got = pinned(&server, &ca, TlsOptions::default()).await?;
        assert_eq!(
            got.map_err(|error| format!("{speaks:?}: {error:?}"))?,
            "tls ok"
        );

        let stream = TcpStream::connect(server.address).await?;
        let mut stream = tls.connect(HOST, stream).await?;
        stream.write_all(b"GET / HTTP/1.1\r\n\r\n").await?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await?;
        assert_eq!(answer, ANSWER, "{speaks:?}");
    }
    Ok(())
}

/// Why it failed, in words and with Node's code.
#[tokio::test]
async fn a_server_nothing_can_be_agreed_with_is_said_to_be_one() -> Result<(), TestError> {
    let (certificate, ca) = certificates()?;
    let only = |ciphers: &str| TlsOptions {
        ciphers: Some(ciphers.to_string()),
        ..TlsOptions::default()
    };
    let no_cipher = "no common cipher, or no site under this name: the server refused every TLS cipher offered (alert 40, handshake failure)";
    let no_version = "no common TLS version: the server speaks none that this connection allows (TLS 1.2 and 1.3 unless set otherwise)";
    for (speaks, options, code, words) in [
        (
            RSA_KEY_EXCHANGE,
            only("ECDHE-RSA-AES256-SHA384"),
            "ERR_SSL_SSL/TLS_ALERT_HANDSHAKE_FAILURE",
            no_cipher,
        ),
        (
            ECDHE_CBC,
            only("AES256-GCM-SHA384"),
            "ERR_SSL_SSL/TLS_ALERT_HANDSHAKE_FAILURE",
            no_cipher,
        ),
        (
            Speaks::Tls11,
            TlsOptions::default(),
            "ERR_SSL_TLSV1_ALERT_PROTOCOL_VERSION",
            no_version,
        ),
    ] {
        let server = Server::answering(speaks.server(&certificate, None)?, ANSWER).await?;
        let Err(PinnedRequestError::Unanswered { reason, .. }) =
            pinned(&server, &ca, options).await?
        else {
            return Err(format!("{speaks:?} answered").into());
        };
        let said = (reason.to_string(), reason);
        assert!(
            matches!(&said, (said, Unanswered::Tls { code: Some(told), .. }) if said == words && told == code),
            "{speaks:?}: {said:?}"
        );
    }

    // A client of the caller's own, asked why it got no answer.
    let server = Server::answering(Speaks::Tls11.server(&certificate, None)?, ANSWER).await?;
    let client = finding(&server, |builder| builder)?;
    let url = format!("https://{HOST}:{}/", server.port());
    let error = client.get(url).send().await.err().ok_or("it answered")?;
    assert_eq!(unanswered_reason(&error, &[]).to_string(), no_version);
    Ok(())
}
