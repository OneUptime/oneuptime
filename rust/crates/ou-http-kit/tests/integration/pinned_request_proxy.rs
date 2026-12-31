//! Where a pinned request goes when the environment names a proxy (#13957).
//!
//! Node's pinned agents (`DataSourceEgressGuard.createPinnedAgents`) go through
//! the outbound proxy the operator configured, where the proxy looks the name up;
//! VMHttpBridge's agents and `PinnedAgentOptions.direct` never do, so only the
//! addresses the checks approved are dialled. `send_pinned_request` is the first,
//! `send_pinned_request_direct` the second.
//!
//! reqwest reads `HTTP_PROXY` and its kin when a client is built. A test may not
//! set this process's environment (that is `unsafe`, which the workspace forbids),
//! so each test runs itself again as a child process with every proxy variable
//! naming a fake proxy, and counts what reached the proxy and what reached the
//! target.

use std::future::IntoFuture;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::routing::get;
use axum::Router;
use http::{HeaderMap, Method, StatusCode};
use ou_http_kit::testing::{is_behind_a_proxy, run_again, run_behind_a_proxy};
use ou_http_kit::{
    send_pinned_request, send_pinned_request_direct, AllowlistEntry, CertificateCheck,
    PinnedRequest, RetryConfig, SsrfPolicy, StepCertificateCheck, StepRequest, TlsOptions,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// Set in the child: the target's port.
const CHILD_TARGET_PORT: &str = "OU_HTTP_KIT_PINNED_PROXY_CHILD_TARGET_PORT";
const PROXY_VARIABLES: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

/// What the fake proxy answers whoever connects.
const BAD_GATEWAY: &[u8] =
    b"HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
/// What it answers somebody whose login it does not take.
const NO_LOGIN: &[u8] =
    b"HTTP/1.1 407 Proxy Authentication Required\r\nproxy-authenticate: Basic\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";

#[tokio::test]
async fn a_direct_pinned_request_never_goes_through_the_proxy_the_environment_names() -> TestResult
{
    if let Some(port) = child_target_port()? {
        let answer = send_pinned_request_direct(
            &policy(),
            &retry(),
            Method::GET,
            &format!("http://pinned.test:{port}/"),
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            HeaderMap::new(),
            None,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(&answer.body[..], b"reached");
        return Ok(());
    }
    let reached = in_a_child_with_a_proxy(
        "a_direct_pinned_request_never_goes_through_the_proxy_the_environment_names",
    )
    .await?;
    assert_eq!(reached.proxy, 0, "the proxy was asked");
    assert_eq!(reached.target, 1, "the target was not reached once");
    Ok(())
}

#[tokio::test]
async fn a_pinned_request_goes_through_the_proxy_the_environment_names_as_nodes_pinned_agents_do(
) -> TestResult {
    if let Some(port) = child_target_port()? {
        let answer = send_pinned_request(
            &policy(),
            &retry(),
            Method::GET,
            &format!("http://pinned.test:{port}/"),
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            HeaderMap::new(),
            None,
        )
        .await?;
        // The fake proxy's answer.
        assert_eq!(answer.status, StatusCode::BAD_GATEWAY);
        return Ok(());
    }
    let reached = in_a_child_with_a_proxy(
        "a_pinned_request_goes_through_the_proxy_the_environment_names_as_nodes_pinned_agents_do",
    )
    .await?;
    assert!(reached.proxy >= 1, "the proxy was not asked");
    assert_eq!(reached.target, 0, "the target was dialled past the proxy");
    Ok(())
}

#[tokio::test]
async fn a_pinned_request_finds_the_proxy_the_environment_names_by_its_host_name() -> TestResult {
    if let Some(port) = child_target_port()? {
        let request = PinnedRequest {
            method: Method::GET,
            url: &format!("http://pinned.test:{port}/"),
            resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            headers: HeaderMap::new(),
            body: None,
            certificate_check: CertificateCheck::Required,
            tls_options: TlsOptions::default(),
        };
        let answer = request.send(&policy(), &retry()).await?;
        assert_eq!(answer.status, StatusCode::BAD_GATEWAY);
        return Ok(());
    }
    let reached = in_a_child_with_a_proxy_at(
        "a_pinned_request_finds_the_proxy_the_environment_names_by_its_host_name",
        "localhost",
        &[BAD_GATEWAY],
    )
    .await?;
    assert!(reached.proxy >= 1, "the proxy was not asked");
    assert_eq!(reached.target, 0, "the target was dialled past the proxy");
    Ok(())
}

/// A step whose https request the proxy opens no tunnel for says that it was the proxy, and not
/// where the proxy is.
#[tokio::test]
async fn a_step_says_that_the_proxy_opened_no_connection_to_its_server() -> TestResult {
    if let Some(port) = child_target_port()? {
        let url = Url::parse(&format!("https://pinned.test:{port}/?key=secret"))?;
        let step = StepRequest {
            url: &url,
            time_limit: retry().request_timeout,
            certificate_check: StepCertificateCheck::AsEveryRequest,
        };
        let hung_up = format!("The outbound proxy did not open a connection to pinned.test:{port}, so the request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host.");
        for words in [
            format!("The outbound proxy answered 407 Proxy Authentication Required: it did not take OneUptime's user name and password, so the request to pinned.test:{port} was not sent. Ask whoever runs this OneUptime server to check the user name and password in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY."),
            told_of_a_403(&port),
            hung_up,
        ] {
            let request = PinnedRequest {
                method: Method::GET,
                url: url.as_str(),
                resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
                headers: HeaderMap::new(),
                body: None,
                certificate_check: CertificateCheck::Required,
                tls_options: TlsOptions::default(),
            };
            let error = request.send(&policy(), &retry()).await.err();
            let error = error.ok_or("the request was answered")?;
            assert_eq!(step.failure(&error, Duration::ZERO).to_string(), words);
        }
        return Ok(());
    }
    let reached = in_a_child_with_a_proxy_at(
        "a_step_says_that_the_proxy_opened_no_connection_to_its_server",
        "127.0.0.1",
        &[
            b"HTTP/1.1 407 Proxy Authentication Required\r\nproxy-authenticate: Basic\r\n\r\n",
            b"HTTP/1.1 403 Forbidden\r\n\r\n",
            b"",
        ],
    )
    .await?;
    assert_eq!((reached.proxy, reached.target), (3, 0));
    Ok(())
}

/// Whoever sends a request reads that it was the proxy that refused it, over http too, where the
/// refusal comes as an answer (#17553).
#[tokio::test]
async fn a_request_the_proxy_refuses_says_so() -> TestResult {
    if let Some(port) = child_target_port()? {
        let no_login = format!("HTTP request failed: The outbound proxy answered 407 Proxy Authentication Required: it did not take OneUptime's user name and password, so the request to pinned.test:{port} was not sent. Ask whoever runs this OneUptime server to check the user name and password in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY.");
        let not_opened = format!("HTTP request failed: {}", told_of_a_403(&port));
        for (scheme, words) in [
            ("https", &no_login),
            ("https", &not_opened),
            ("http", &no_login),
        ] {
            let error = send_pinned_request(
                &policy(),
                &retry(),
                Method::GET,
                &format!("{scheme}://pinned.test:{port}/?key=secret"),
                vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
                HeaderMap::new(),
                None,
            )
            .await
            .err()
            .ok_or("the request was answered")?;
            assert_eq!(error.to_string(), *words);
        }
        return Ok(());
    }
    let reached = in_a_child_with_a_proxy_at(
        "a_request_the_proxy_refuses_says_so",
        "127.0.0.1",
        &[NO_LOGIN, b"HTTP/1.1 403 Forbidden\r\n\r\n", NO_LOGIN],
    )
    .await?;
    assert_eq!((reached.proxy, reached.target), (3, 0));
    Ok(())
}

/// A proxy that takes no connection, or whose name leads nowhere, is not taken for the server that
/// was asked (#17553).
#[tokio::test]
async fn a_request_says_that_the_proxy_was_not_reached() -> TestResult {
    if let Some(port) = child_target_port()? {
        for scheme in ["https", "http"] {
            let error = send_pinned_request(
                &policy(),
                &retry(),
                Method::GET,
                &format!("{scheme}://pinned.test:{port}/?key=secret"),
                vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
                HeaderMap::new(),
                None,
            )
            .await
            .err()
            .ok_or("the request was answered")?;
            assert_eq!(error.to_string(), format!("HTTP request failed: The outbound proxy could not be reached, so the request to pinned.test:{port} was not sent. Ask whoever runs this OneUptime server to check the proxy set in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY."));
        }
        return Ok(());
    }
    let refuses = format!("http://{}", ou_runtime::testing::address_of_its_own()?);
    for proxy in [refuses.as_str(), "http://nowhere.invalid:3128"] {
        let mut set = vec![(CHILD_TARGET_PORT, "8443".into())];
        set.extend(PROXY_VARIABLES.map(|variable| (variable, proxy.into())));
        let test = "pinned_request_proxy::a_request_says_that_the_proxy_was_not_reached";
        run_again(test, &set, &["NO_PROXY", "no_proxy"]).await?;
    }
    Ok(())
}

/// The name a request asks for in the handshake is said there alone. The proxy is asked for the
/// host whose addresses were checked — or on backends where SNI overrides the URL host (rustls),
/// a mismatched custom servername is refused before contacting the proxy.
#[tokio::test]
async fn a_server_name_of_the_request_s_own_is_not_whom_the_proxy_is_asked_for() -> TestResult {
    if is_behind_a_proxy() {
        let request = PinnedRequest {
            method: Method::GET,
            url: "https://pinned.test/",
            resolved_ips: vec![IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7))],
            headers: HeaderMap::new(),
            body: None,
            certificate_check: CertificateCheck::Required,
            tls_options: TlsOptions {
                servername: Some("other.test".to_string()),
                ..TlsOptions::default()
            },
        };
        let refused = request.send(&policy(), &retry()).await;
        assert!(refused.is_err(), "the proxy opens no connection");
        return Ok(());
    }
    let test = "pinned_request_proxy::a_server_name_of_the_request_s_own_is_not_whom_the_proxy_is_asked_for";
    let asked = run_behind_a_proxy(test, "").await?;
    if cfg!(feature = "openssl") {
        assert_eq!(asked, ["CONNECT pinned.test:443"]);
    } else {
        assert!(
            asked.is_empty(),
            "rustls backend must refuse mismatched servername before connecting to proxy, got {asked:?}"
        );
    }
    Ok(())
}

/// What a request says that the proxy answered with `403`. The library through which the agent and
/// the CLI open their connections tells of no status but `407`.
fn told_of_a_403(port: &str) -> String {
    let not_sent = match cfg!(feature = "openssl") {
        true => ": it answered 403 Forbidden. The request was not sent",
        false => ", so the request was not sent",
    };
    format!("The outbound proxy did not open a connection to pinned.test:{port}{not_sent}. Ask whoever runs this OneUptime server to let the proxy reach that host.")
}

fn child_target_port() -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    match std::env::var_os(CHILD_TARGET_PORT) {
        None => Ok(None),
        Some(port) => Ok(Some(
            port.into_string().map_err(|_| "the port is not text")?,
        )),
    }
}

fn policy() -> SsrfPolicy {
    SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("pinned.test".to_string())],
        ..SsrfPolicy::default()
    }
}

fn retry() -> RetryConfig {
    RetryConfig {
        max_attempts: 1,
        request_timeout: Duration::from_secs(10),
        ..RetryConfig::default()
    }
}

/// What each server was reached by.
struct Reached {
    proxy: usize,
    target: usize,
}

/// Runs `test` again in a child process whose proxy variables all name a fake
/// proxy, with a target it may reach, and counts who was reached.
async fn in_a_child_with_a_proxy(
    test: &str,
) -> Result<Reached, Box<dyn std::error::Error + Send + Sync>> {
    in_a_child_with_a_proxy_at(test, "127.0.0.1", &[BAD_GATEWAY]).await
}

/// The same, the proxy named by `proxy_host` and giving each connection the next of `answers`,
/// the last one again and again.
async fn in_a_child_with_a_proxy_at(
    test: &str,
    proxy_host: &str,
    answers: &'static [&'static [u8]],
) -> Result<Reached, Box<dyn std::error::Error + Send + Sync>> {
    let target_hits = Arc::new(AtomicUsize::new(0));
    let hits = Arc::clone(&target_hits);
    let app = Router::new().route(
        "/",
        get(move || {
            let hits = Arc::clone(&hits);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                "reached"
            }
        }),
    );
    let target = TcpListener::bind("127.0.0.1:0").await?;
    let target_port = target.local_addr()?.port();
    let target_task = tokio::spawn(axum::serve(target, app).into_future());

    // A proxy that counts who connects and refuses them all.
    let proxy = TcpListener::bind("127.0.0.1:0").await?;
    let proxy_url = format!("http://{proxy_host}:{}", proxy.local_addr()?.port());
    let proxy_hits = Arc::new(AtomicUsize::new(0));
    let connections = Arc::clone(&proxy_hits);
    let proxy_task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = proxy.accept().await {
            let answered = connections.fetch_add(1, Ordering::SeqCst);
            let mut request = [0u8; 1024];
            let _ = socket.read(&mut request).await;
            if let Some(answer) = answers.get(answered).or(answers.last()) {
                let _ = socket.write_all(answer).await;
            }
        }
    });

    let full_test = format!("pinned_request_proxy::{test}");
    let mut child = std::process::Command::new(std::env::current_exe()?);
    child
        .args([full_test.as_str(), "--exact", "--nocapture"])
        .env(CHILD_TARGET_PORT, target_port.to_string())
        .env_remove("NO_PROXY")
        .env_remove("no_proxy");
    for variable in PROXY_VARIABLES {
        child.env(variable, &proxy_url);
    }
    let output = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::task::spawn_blocking(move || child.output()),
    )
    .await???;
    target_task.abort();
    proxy_task.abort();

    assert!(
        output.status.success(),
        "the child failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(Reached {
        proxy: proxy_hits.load(Ordering::SeqCst),
        target: target_hits.load(Ordering::SeqCst),
    })
}
