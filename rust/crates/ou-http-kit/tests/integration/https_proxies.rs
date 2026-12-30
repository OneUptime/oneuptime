//! The certificate of an outbound proxy that is reached over TLS: it is checked as every other
//! request checks its server's, whatever a request says of its own server (#17556).
#![cfg(feature = "openssl")]

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use http::{HeaderMap, Method};
use ou_http_kit::testing::run_again;
use ou_http_kit::{
    trusting_process_roots, AllowlistEntry, CertificateCheck, PinnedRequest, RetryConfig,
    SsrfPolicy, TlsOptions,
};
use ou_tls::testing::{accept, Certificate, Server, Speaks, SslContext, TestError, Wanted, HOST};
use parking_lot::Mutex;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const TEST: &str =
    "https_proxies::a_proxy_s_certificate_is_checked_whatever_a_request_says_of_its_server";

/// Set in the child: the URL it asks for, how it checks the certificate of that server, and the
/// CA it names for it.
const URL: &str = "OU_TEST_PROXY_CHILD_URL";
const CHECK: &str = "OU_TEST_PROXY_CHILD_CHECK";
const CA: &str = "OU_TEST_PROXY_CHILD_CA";

const ANSWER: &str = "HTTP/1.1 200 OK\r\ncontent-length: 6\r\nconnection: close\r\n\r\ntls ok";

/// How a child asks.
#[derive(Debug, Clone, Copy)]
enum Asks {
    /// With "Allow self-signed certificates".
    WithoutACheck,
    /// With a CA certificate of its own.
    WithItsCa,
    /// With a client that leaves TLS as it is, and takes HTTP/2 where it is offered.
    AsEveryClient,
    /// The same with `NODE_TLS_REJECT_UNAUTHORIZED=0`: the installation checks nothing.
    WhereNothingIsChecked,
}

#[tokio::test]
async fn a_proxy_s_certificate_is_checked_whatever_a_request_says_of_its_server(
) -> Result<(), TestError> {
    if let Ok(url) = std::env::var(URL) {
        println!("{}", ask(&url).await?);
        return Ok(());
    }
    // In NODE_EXTRA_CA_CERTS, so every request trusts it, and named by a step for its server.
    let operators = Certificate::self_signed(Wanted::authority("Operator CA"))?;
    let steps = Certificate::self_signed(Wanted::authority("Lab CA"))?;
    let of_a_proxy = Wanted {
        common_name: "localhost",
        names: &["localhost"],
        ..Wanted::default()
    };
    let self_signed_server = Certificate::self_signed(Wanted::plain_self_signed())?;
    let steps_server = steps.sign(Wanted::default())?;
    let operators_server = operators.sign(Wanted::default())?;
    let unknown_proxy = Certificate::self_signed(of_a_proxy)?;
    let steps_proxy = steps.sign(of_a_proxy)?;
    let trusted_proxy = operators.sign(of_a_proxy)?;
    for (asks, server, of_the_proxy, reached) in [
        (
            Asks::WithoutACheck,
            &self_signed_server,
            &unknown_proxy,
            false,
        ),
        (
            Asks::WithoutACheck,
            &self_signed_server,
            &trusted_proxy,
            true,
        ),
        (Asks::WithItsCa, &steps_server, &steps_proxy, false),
        (Asks::WithItsCa, &steps_server, &trusted_proxy, true),
        (Asks::AsEveryClient, &operators_server, &trusted_proxy, true),
        (
            Asks::WhereNothingIsChecked,
            &self_signed_server,
            &unknown_proxy,
            true,
        ),
    ] {
        let server = Server::answering(Speaks::Tls13.server(server, None)?, ANSWER).await?;
        let port = server.port();
        let asked = Arc::new(Mutex::new(Vec::new()));
        // It would take HTTP/2, were that offered to it.
        let proxy = proxy(Speaks::Http2.server(of_the_proxy, None)?, port, &asked).await?;

        let url = format!("https://{HOST}:{port}/");
        let printed = in_a_child(asks, &url, &proxy, [&operators, &steps]).await?;
        assert_eq!(
            printed.contains("answered: tls ok"),
            reached,
            "{asks:?}: {printed}"
        );
        let tunnels = match reached {
            true => vec![format!("CONNECT {HOST}:{port} HTTP/1.1")],
            false => Vec::new(),
        };
        assert_eq!(*asked.lock(), tunnels, "{asks:?}");
        if reached {
            continue;
        }
        assert_tells_of_the_proxy(&printed, port);
        // An http:// URL's request is itself what the proxy is asked.
        let url = format!("http://{HOST}/");
        let printed = in_a_child(asks, &url, &proxy, [&operators, &steps]).await?;
        assert_tells_of_the_proxy(&printed, 80);
        assert!(asked.lock().is_empty(), "{asks:?}: {:?}", asked.lock());
    }
    Ok(())
}

/// Whoever reads why a request to `port` failed must not look at that server's certificate.
fn assert_tells_of_the_proxy(printed: &str, port: u16) {
    let told = "failed: The outbound proxy's certificate could not be verified (";
    let not_sent = format!("), so the request to {HOST}:{port} was not sent. ");
    assert!(
        printed.contains(told) && printed.contains(&not_sent),
        "{printed}"
    );
}

/// Runs the test again behind `proxy`, to ask for `url`: what it printed.
async fn in_a_child(
    asks: Asks,
    url: &str,
    proxy: &Server,
    [operators, steps]: [&Certificate; 2],
) -> Result<String, TestError> {
    let mut extra = tempfile::NamedTempFile::new()?;
    std::io::Write::write_all(&mut extra, operators.pem()?.as_bytes())?;
    let proxy = format!("https://localhost:{}", proxy.port());
    let mut set = vec![
        (URL, url.into()),
        ("NODE_EXTRA_CA_CERTS", extra.path().into()),
        ("HTTPS_PROXY", proxy.clone().into()),
        ("HTTP_PROXY", proxy.into()),
    ];
    match asks {
        Asks::WithoutACheck => set.push((CHECK, "off".into())),
        Asks::WithItsCa => set.push((CA, steps.pem()?.into())),
        Asks::AsEveryClient => {}
        Asks::WhereNothingIsChecked => set.push(("NODE_TLS_REJECT_UNAUTHORIZED", "0".into())),
    }
    let removed = [
        "https_proxy",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ];
    run_again(TEST, &set, &removed).await
}

/// The child: what became of its request for `url`.
async fn ask(url: &str) -> Result<String, TestError> {
    let check = std::env::var(CHECK).is_ok();
    let ca = std::env::var(CA).ok();
    if !check && ca.is_none() {
        let client = trusting_process_roots(reqwest::Client::builder()).build()?;
        let answer = client.get(url).send().await?.text().await?;
        return Ok(format!("answered: {answer}"));
    }
    let request = PinnedRequest {
        method: Method::GET,
        url,
        resolved_ips: vec![IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7))],
        headers: HeaderMap::new(),
        body: None,
        certificate_check: match check {
            true => CertificateCheck::Skipped,
            false => CertificateCheck::Required,
        },
        tls_options: TlsOptions {
            ca_pems: ca.map(|pem| vec![pem]),
            ..TlsOptions::default()
        },
    };
    let policy = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost(HOST.to_string())],
        ..SsrfPolicy::default()
    };
    let once = RetryConfig {
        max_attempts: 1,
        request_timeout: Duration::from_secs(20),
        ..RetryConfig::default()
    };
    Ok(match request.send(&policy, &once).await {
        Ok(answer) => format!("answered: {}", String::from_utf8_lossy(&answer.body)),
        Err(error) => format!("failed: {error}"),
    })
}

/// A proxy that is reached over TLS, opens a tunnel to `port` for whoever asks for one, and
/// keeps in `asked` what it was asked for.
async fn proxy(
    tls: SslContext,
    port: u16,
    asked: &Arc<Mutex<Vec<String>>>,
) -> Result<Server, TestError> {
    let asked = Arc::clone(asked);
    Server::start(move |stream| {
        let (tls, asked) = (tls.clone(), Arc::clone(&asked));
        async move {
            let _ = serve(&tls, stream, port, &asked).await;
        }
    })
    .await
}

async fn serve(
    tls: &SslContext,
    stream: TcpStream,
    port: u16,
    asked: &Mutex<Vec<String>>,
) -> Result<(), TestError> {
    let stream = accept(tls, stream).await?;
    if stream.ssl().selected_alpn_protocol() == Some(b"h2") {
        asked.lock().push("something in HTTP/2".to_string());
        return Ok(());
    }
    let mut client = BufReader::new(stream);
    let mut line = String::new();
    client.read_line(&mut line).await?;
    asked.lock().push(line.trim_end().to_string());
    while line != "\r\n" {
        line.clear();
        if client.read_line(&mut line).await? == 0 {
            return Ok(());
        }
    }
    let mut server = TcpStream::connect(("127.0.0.1", port)).await?;
    client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
    tokio::io::copy_bidirectional(&mut client, &mut server).await?;
    Ok(())
}
