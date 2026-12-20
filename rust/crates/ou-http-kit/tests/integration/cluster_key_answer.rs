//! The cluster key request that hands back its answer
//! (`post_internal_with_cluster_key_for_answer`), as the ingress asks the app
//! for its certificates: the key URI-encoded in its header alone, the JSON
//! body, no redirect followed, and the answer whatever its status.

use std::future::IntoFuture;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use axum::response::Redirect;
use axum::routing::post;
use axum::Router;
use ou_http_kit::{post_internal_with_cluster_key_for_answer, ClusterKeyError, CLUSTER_KEY_HEADER};
use serde_json::json;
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
