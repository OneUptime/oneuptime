//! A script's request never goes through a proxy the environment names (#13957).
//!
//! VMHttpBridge sends a script's requests on agents of its own, with axios's
//! proxy off, to the one address the guard validated. Through a proxy, the proxy
//! would look the name up again, so a name the guard saw resolve to a public
//! address could be dialled at a private one.
//!
//! A test may not set this process's environment (that is `unsafe`, which the
//! workspace forbids), so the test runs itself again as a child process with
//! every proxy variable naming a fake proxy, and counts what reached the proxy
//! and what reached the target.

use std::future::IntoFuture;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::routing::get;
use axum::Router;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_sandbox::{
    DnsLookup, HttpBridge, PinnedHttpBridge, SandboxError, SandboxOptions, SandboxRunner,
};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const CHILD_TARGET_PORT: &str = "OU_SANDBOX_REQUEST_PROXY_CHILD_TARGET_PORT";
const THIS_TEST: &str =
    "request_proxy::a_scripts_request_never_goes_through_the_proxy_the_environment_names";
const PROXY_VARIABLES: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

/// Every name is the loopback address, as the guard saw it.
#[derive(Debug)]
struct Loopback;

#[async_trait]
impl DnsLookup for Loopback {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
    }
}

#[tokio::test]
async fn a_scripts_request_never_goes_through_the_proxy_the_environment_names() -> TestResult {
    if let Some(port) = std::env::var_os(CHILD_TARGET_PORT) {
        let port = port.into_string().map_err(|_| "the port is not text")?;
        let policy = SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("sandbox.pinned.test".to_string())],
            ..SsrfPolicy::default()
        };
        let bridge: Arc<dyn HttpBridge> =
            Arc::new(PinnedHttpBridge::with_dns(policy, Arc::new(Loopback)));
        let result = SandboxRunner::new()
            .run_code(
                &format!(
                    r#"const answer = await axios.get("http://sandbox.pinned.test:{port}/");
                    return {{ status: answer.status, data: answer.data }};"#
                ),
                SandboxOptions {
                    http_bridge: Some(bridge),
                    ..SandboxOptions::default()
                },
            )
            .await;
        assert_eq!(result.script_error, None, "{result:?}");
        assert_eq!(
            result.return_value,
            json!({ "status": 200, "data": "reached" })
        );
        return Ok(());
    }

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
    let proxy_url = format!("http://{}", proxy.local_addr()?);
    let proxy_hits = Arc::new(AtomicUsize::new(0));
    let connections = Arc::clone(&proxy_hits);
    let proxy_task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = proxy.accept().await {
            connections.fetch_add(1, Ordering::SeqCst);
            let mut request = [0u8; 1024];
            let _ = socket.read(&mut request).await;
            let _ = socket
                .write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                )
                .await;
        }
    });

    let mut child = std::process::Command::new(std::env::current_exe()?);
    child
        .args([THIS_TEST, "--exact", "--nocapture"])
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
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 0, "the proxy was asked");
    assert_eq!(
        target_hits.load(Ordering::SeqCst),
        1,
        "the target was not reached once"
    );
    Ok(())
}
