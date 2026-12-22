use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use ou_http_kit::AllowlistEntry;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use super::*;
use crate::external_mcp::egress::McpEgress;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Clone, Default)]
struct TokenServerState {
    mode: Arc<parking_lot::Mutex<String>>,
    calls: Arc<AtomicUsize>,
}

async fn token_endpoint(
    State(state): State<TokenServerState>,
    headers: HeaderMap,
    body: String,
) -> (StatusCode, Json<Value>) {
    let call_num = state.calls.fetch_add(1, Ordering::SeqCst);
    let mode = state.mode.lock().clone();
    match mode.as_str() {
        "basic_refuse_then_post_ok" => {
            if headers.get("authorization").is_some() {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"error": "invalid_client"})),
                )
            } else if body.contains("client_id=cid") && body.contains("client_secret=csecret") {
                (
                    StatusCode::OK,
                    Json(
                        json!({"access_token": format!("tok-post-{call_num}"), "expires_in": "3600"}),
                    ),
                )
            } else {
                (StatusCode::BAD_REQUEST, Json(json!({"error": "bad_body"})))
            }
        }
        "server_error" => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "server_error"})),
        ),
        "missing_token" => (StatusCode::OK, Json(json!({"expires_in": 300}))),
        "default_lifetime" => (
            StatusCode::OK,
            Json(json!({"access_token": "tok-default", "expires_in": "not-a-number"})),
        ),
        "slow" => {
            tokio::time::sleep(Duration::from_secs(2)).await;
            (StatusCode::OK, Json(json!({"access_token": "late"})))
        }
        _ => (
            StatusCode::OK,
            Json(json!({"access_token": "tok-basic", "expires_in": 600})),
        ),
    }
}

#[tokio::test]
async fn external_mcp_sign_in_covers_all_auth_modes_oauth_fallback_caching_and_errors() -> TestResult
{
    // Pure helpers
    assert_eq!(js_number_of("  "), 0.0);
    assert_eq!(js_number_of(" 3600 "), 3600.0);
    assert!(js_number_of("abc").is_nan());
    let key1 = token_cache_key("srv-1", None);
    assert!(key1.starts_with("srv-1:"));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let state = TokenServerState::default();
    let app = Router::new()
        .route("/token", post(token_endpoint))
        .with_state(state.clone());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let egress = McpEgress {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..McpEgress::default()
    };

    // 1. None, BearerToken, Headers
    let none = SignIn::new(
        SignInSettings {
            auth_type: ExternalMcpServerAuthType::None,
            bearer_token: None,
            headers: Vec::new(),
            oauth: None,
        },
        "k-none".to_string(),
        Duration::from_secs(5),
    );
    assert!(!none.asks_for_token());
    assert!(none.headers(&egress).await?.is_empty());
    assert!(none.secret_values().is_empty());

    let bearer = SignIn::new(
        SignInSettings {
            auth_type: ExternalMcpServerAuthType::BearerToken,
            bearer_token: Some("secret-bearer".to_string()),
            headers: vec![("X-Custom".to_string(), "hdr-secret".to_string())],
            oauth: None,
        },
        "k-bearer".to_string(),
        Duration::from_secs(5),
    );
    assert_eq!(
        bearer.headers(&egress).await?,
        vec![(
            "Authorization".to_string(),
            "Bearer secret-bearer".to_string()
        )]
    );
    assert_eq!(bearer.secret_values(), vec!["secret-bearer", "hdr-secret"]);

    let hdrs = SignIn::new(
        SignInSettings {
            auth_type: ExternalMcpServerAuthType::Headers,
            bearer_token: None,
            headers: vec![("X-Key".to_string(), "kval".to_string())],
            oauth: None,
        },
        "k-hdrs".to_string(),
        Duration::from_secs(5),
    );
    assert_eq!(
        hdrs.headers(&egress).await?,
        vec![("X-Key".to_string(), "kval".to_string())]
    );

    // 2. OAuth missing credentials -> TokenRequestFailed
    let missing_oauth = SignIn::new(
        SignInSettings {
            auth_type: ExternalMcpServerAuthType::OAuthClientCredentials,
            bearer_token: None,
            headers: Vec::new(),
            oauth: None,
        },
        "k-missing-oauth".to_string(),
        Duration::from_secs(5),
    );
    assert!(missing_oauth.asks_for_token());
    assert_eq!(
        missing_oauth.headers(&egress).await.err().map(|e| e.kind),
        Some(FailureKind::TokenRequestFailed)
    );

    // 3. OAuth Basic refused -> automatic Post fallback + cache hit + forget_access_token
    *state.mode.lock() = "basic_refuse_then_post_ok".to_string();
    let oauth_cfg = OAuthClient {
        token_url: format!("http://{addr}/token"),
        client_id: "cid".to_string(),
        client_secret: "csecret".to_string(),
        scope: Some("read".to_string()),
        audience: Some("mcp".to_string()),
    };
    let ck = token_cache_key("srv-oauth-1", Some(&oauth_cfg));
    let oauth_sign_in = SignIn::new(
        SignInSettings {
            auth_type: ExternalMcpServerAuthType::OAuthClientCredentials,
            bearer_token: None,
            headers: Vec::new(),
            oauth: Some(oauth_cfg.clone()),
        },
        ck,
        Duration::from_secs(5),
    );
    let h1 = oauth_sign_in.headers(&egress).await?;
    assert!(h1[0].1.starts_with("Bearer tok-post-"));
    assert!(oauth_sign_in
        .secret_values()
        .iter()
        .any(|v| v.starts_with("tok-post-")));

    // Second call hits token cache without calling server
    let calls_after_first = state.calls.load(Ordering::SeqCst);
    let h2 = oauth_sign_in.headers(&egress).await?;
    assert_eq!(h1, h2);
    assert_eq!(state.calls.load(Ordering::SeqCst), calls_after_first);

    // Forget token -> re-fetches using cached Post auth directly
    oauth_sign_in.forget_access_token();
    *state.mode.lock() = "default_lifetime".to_string();
    let h3 = oauth_sign_in.headers(&egress).await?;
    assert_eq!(h3[0].1, "Bearer tok-default");

    // 4. Server 500 error -> TokenRequestFailed with status
    oauth_sign_in.forget_access_token();
    *state.mode.lock() = "server_error".to_string();
    let err_500 = oauth_sign_in
        .headers(&egress)
        .await
        .err()
        .ok_or("expected 500 error")?;
    assert_eq!(err_500.status, Some(500));

    // 5. Missing access_token in 200 JSON -> TokenRequestFailed
    *state.mode.lock() = "missing_token".to_string();
    let err_missing = oauth_sign_in
        .headers(&egress)
        .await
        .err()
        .ok_or("expected missing token error")?;
    assert!(err_missing.message.contains("without an access token"));

    // 6. Timeout on token request
    let short_timeout = SignIn::new(
        SignInSettings {
            auth_type: ExternalMcpServerAuthType::OAuthClientCredentials,
            bearer_token: None,
            headers: Vec::new(),
            oauth: Some(oauth_cfg),
        },
        "k-timeout".to_string(),
        Duration::from_millis(50),
    );
    *state.mode.lock() = "slow".to_string();
    let err_to = short_timeout
        .headers(&egress)
        .await
        .err()
        .ok_or("expected timeout")?;
    assert_eq!(err_to.kind, FailureKind::TokenRequestFailed);

    server.abort();
    Ok(())
}
