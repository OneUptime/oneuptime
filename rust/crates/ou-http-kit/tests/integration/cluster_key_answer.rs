//! The cluster key request that hands back its answer
//! (`post_internal_with_cluster_key_for_answer`), as the ingress asks the app
//! for its certificates: the key URI-encoded in its header alone, the JSON
//! body, no redirect followed, and the answer whatever its status.

use std::future::IntoFuture;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use axum::response::Redirect;
use axum::routing::post;
use axum::Router;
use ou_http_kit::{
    post_internal_with_cluster_key, post_internal_with_cluster_key_for_answer, ClusterKeyError,
    CLUSTER_KEY_HEADER,
};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Each request's key, as its header had it, and its body.
type Seen = Arc<Mutex<Vec<(Option<String>, serde_json::Value)>>>;

const WAIT: Duration = Duration::from_secs(30);

#[tokio::test]
async fn the_answer_comes_back_whatever_its_status_and_no_redirect_is_followed() -> TestResult {
    let seen: Seen = Arc::default();
    let recorded = Arc::clone(&seen);
    let app = Router::new()
        .route(
            "/api/ingress/certificates",
            post(move |headers: HeaderMap, body: String| {
                let recorded = Arc::clone(&recorded);
                async move {
                    let key = headers
                        .get(CLUSTER_KEY_HEADER)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_string);
                    let body = serde_json::from_str(&body).unwrap_or_default();
                    recorded.lock().await.push((key, body));
                    (StatusCode::NOT_FOUND, "no such route")
                }
            }),
        )
        .route(
            "/moved",
            post(|| async { Redirect::temporary("/elsewhere") }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(axum::serve(listener, app).into_future());

    let answer = post_internal_with_cluster_key_for_answer(
        &format!("http://{address}/api/ingress/certificates"),
        "Ab+c/d=e@f&g%h-3b9f1c7e5a2d",
        &json!({"set": "custom-domains", "etag": ""}),
        WAIT,
        WAIT,
    )
    .await?;
    assert_eq!(answer.status(), 404);
    assert_eq!(answer.text().await?, "no such route");
    assert_eq!(
        seen.lock().await.clone(),
        vec![(
            Some("Ab%2Bc%2Fd%3De%40f%26g%25h-3b9f1c7e5a2d".to_string()),
            json!({"set": "custom-domains", "etag": ""})
        )]
    );

    let moved = post_internal_with_cluster_key_for_answer(
        &format!("http://{address}/moved"),
        "a-key-of-this-installation",
        &json!({}),
        WAIT,
        WAIT,
    )
    .await?;
    assert_eq!(moved.status(), 307);

    for shipped in ["", " secret ", "please-change-this-to-a-random-value"] {
        let refused = post_internal_with_cluster_key_for_answer(
            &format!("http://{address}/api/ingress/certificates"),
            shipped,
            &json!({}),
            WAIT,
            WAIT,
        )
        .await;
        assert!(matches!(refused, Err(ClusterKeyError::ShippedOrEmpty)));
    }
    assert_eq!(seen.lock().await.len(), 1);
    server.abort();

    let closed = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
    let unanswered = post_internal_with_cluster_key_for_answer(
        &format!("http://{closed}/api/ingress/certificates"),
        "a-key-of-this-installation",
        &json!({}),
        WAIT,
        WAIT,
    )
    .await;
    assert!(matches!(unanswered, Err(ClusterKeyError::Transport(_))));
    Ok(())
}

const CHILD_TARGET_PORT: &str = "OU_HTTP_KIT_CLUSTER_KEY_PROXY_TARGET_PORT";
const PROXY_VARIABLES: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

#[tokio::test]
async fn cluster_key_helpers_never_route_through_environment_proxy() -> TestResult {
    if let Ok(port_str) = std::env::var(CHILD_TARGET_PORT) {
        let port: u16 = port_str.parse()?;
        // Use a non-loopback hostname (`127.0.0.1` is skipped by some proxy checks,
        // whereas `127.0.0.2` or explicit proxy env exercises `.no_proxy()` cleanly;
        // `reqwest` honors HTTP_PROXY even for 127.0.0.1 unless `.no_proxy()` is set).
        let endpoint = format!("http://127.0.0.1:{port}/internal");
        post_internal_with_cluster_key(
            &endpoint,
            Some("super-secret-cluster-key"),
            &json!({"op": "one"}),
            WAIT,
        )
        .await?;
        let resp = post_internal_with_cluster_key_for_answer(
            &endpoint,
            "super-secret-cluster-key",
            &json!({"op": "two"}),
            WAIT,
            WAIT,
        )
        .await?;
        assert_eq!(resp.status(), StatusCode::OK);
        return Ok(());
    }

    let target_hits = Arc::new(AtomicUsize::new(0));
    let target_hits_for_route = Arc::clone(&target_hits);
    let target_app = Router::new().route(
        "/internal",
        post(move |headers: HeaderMap| {
            let hits = Arc::clone(&target_hits_for_route);
            async move {
                assert_eq!(
                    headers
                        .get(CLUSTER_KEY_HEADER)
                        .and_then(|v| v.to_str().ok()),
                    Some("super-secret-cluster-key")
                );
                hits.fetch_add(1, Ordering::SeqCst);
                (StatusCode::OK, "ok")
            }
        }),
    );
    let target_listener = TcpListener::bind("127.0.0.1:0").await?;
    let target_port = target_listener.local_addr()?.port();
    let target_task = tokio::spawn(axum::serve(target_listener, target_app).into_future());

    let proxy_hits = Arc::new(AtomicUsize::new(0));
    let proxy_hits_for_srv = Arc::clone(&proxy_hits);
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await?;
    let proxy_addr = proxy_listener.local_addr()?;
    let proxy_task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = proxy_listener.accept().await {
            proxy_hits_for_srv.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                .await;
        }
    });

    let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
    cmd.args([
        "--exact",
        "cluster_key_answer::cluster_key_helpers_never_route_through_environment_proxy",
        "--nocapture",
    ]);
    cmd.env(CHILD_TARGET_PORT, target_port.to_string());
    let proxy_url = format!("http://{proxy_addr}");
    for var in PROXY_VARIABLES {
        cmd.env(var, &proxy_url);
    }
    cmd.env_remove("NO_PROXY").env_remove("no_proxy");
    let output = cmd.output().await?;
    target_task.abort();
    proxy_task.abort();

    assert!(
        output.status.success(),
        "child process failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        proxy_hits.load(Ordering::SeqCst),
        0,
        "cluster key request leaked through HTTP_PROXY"
    );
    assert_eq!(
        target_hits.load(Ordering::SeqCst),
        2,
        "expected both cluster key helpers to reach target directly"
    );
    Ok(())
}
