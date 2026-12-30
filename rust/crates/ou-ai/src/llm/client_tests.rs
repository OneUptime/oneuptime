use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use ou_http_kit::AllowlistEntry;
use serde_json::json;
use tokio::net::TcpListener;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn oai_compat_config(base_url: Option<&str>) -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAICompatible,
        api_key: Some("secret-token".to_string()),
        base_url: base_url.map(str::to_string),
        model_name: None,
        is_global_provider: true,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

#[tokio::test]
async fn fetch_openai_compatible_served_model_covers_config_ssrf_success_empty_redirect_and_http_errors(
) -> TestResult {
    let client = LLMClient::new();

    // Missing base URL
    let err = client
        .fetch_openai_compatible_served_model(&oai_compat_config(None), true)
        .await;
    assert!(matches!(err, Err(LlmError::InvalidConfig(_))));

    // Malformed URL
    let err = client
        .fetch_openai_compatible_served_model(&oai_compat_config(Some("http://[::1")), true)
        .await;
    assert!(matches!(err, Err(LlmError::InvalidConfig(_))));

    // SSRF blocked when non-global provider targets private/loopback host
    let non_global = LLMProviderConfig {
        is_global_provider: false,
        ..oai_compat_config(Some("http://127.0.0.1:9999/v1"))
    };
    let err = client
        .fetch_openai_compatible_served_model(&non_global, true)
        .await;
    assert!(matches!(err, Err(LlmError::SsrfBlocked(_))));

    // Start local mock server with /ok/v1/models, /empty/v1/models, /redir/v1/models, /fail/v1/models
    let app = Router::new()
        .route(
            "/ok/v1/models",
            get(|| async {
                (
                    StatusCode::OK,
                    r#"{"data":[{"id":"llama-3.1-8b-instruct"}]}"#,
                )
            }),
        )
        .route(
            "/empty/v1/models",
            get(|| async { (StatusCode::OK, r#"{"data":[]}"#) }),
        )
        .route(
            "/small-values/v1/models",
            get(|| async { format!("[{}0]", r#"{"a":1},"#.repeat(400_000)) }),
        )
        .route(
            "/redir/v1/models",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [(axum::http::header::LOCATION, "/ok/v1/models")],
                    "",
                )
            }),
        )
        .route(
            "/fail/v1/models",
            get(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    r#"{"error":{"message":"invalid api key"}}"#,
                )
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let allow_ip = AllowlistEntry::parse("127.0.0.1").ok_or("parse loopback allowlist")?;
    let local_client = LLMClient::new()
        .with_dns(Arc::new(StaticDnsLookup::new()))
        .with_extra_allowlist(vec![allow_ip]);

    let ok_model = local_client
        .fetch_openai_compatible_served_model(
            &oai_compat_config(Some(&format!("http://{addr}/ok/v1"))),
            true,
        )
        .await?;
    assert_eq!(ok_model, "llama-3.1-8b-instruct");

    let empty_err = local_client
        .fetch_openai_compatible_served_model(
            &oai_compat_config(Some(&format!("http://{addr}/empty/v1"))),
            true,
        )
        .await;
    assert!(matches!(empty_err, Err(LlmError::InvalidConfig(_))));

    let too_much = local_client
        .fetch_openai_compatible_served_model(
            &oai_compat_config(Some(&format!("http://{addr}/small-values/v1"))),
            true,
        )
        .await;
    assert_eq!(
        too_much.map_err(|error| error.to_string()),
        Err("OpenAICompatible API request failed: the values of the answer take more than 256\u{a0}MB of memory, so it was not read.".to_string())
    );

    let redir_err = local_client
        .fetch_openai_compatible_served_model(
            &oai_compat_config(Some(&format!("http://{addr}/redir/v1"))),
            true,
        )
        .await;
    assert!(matches!(redir_err, Err(LlmError::RedirectRefused(302))));

    let fail_err = local_client
        .fetch_openai_compatible_served_model(
            &oai_compat_config(Some(&format!("http://{addr}/fail/v1"))),
            true,
        )
        .await;
    assert!(matches!(
        fail_err,
        Err(LlmError::ProviderHttp { status: 401, .. })
    ));

    server.abort();
    Ok(())
}

#[tokio::test]
async fn fetch_openai_compatible_served_model_retries_503_and_429() -> TestResult {
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_bg = Arc::clone(&attempts);
    let router = Router::new().route(
        "/flaky/v1/models",
        get(move || {
            let attempts = Arc::clone(&attempts_bg);
            async move {
                match attempts.fetch_add(1, Ordering::SeqCst) {
                    0 => (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [(axum::http::header::RETRY_AFTER, "0")],
                        "busy".to_string(),
                    ),
                    1 => (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(axum::http::header::RETRY_AFTER, "0")],
                        "slow down".to_string(),
                    ),
                    _ => (
                        StatusCode::OK,
                        [(axum::http::header::RETRY_AFTER, "0")],
                        json!({"data": [{"id": "qwen2.5-coder"}]}).to_string(),
                    ),
                }
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let allow = AllowlistEntry::parse("127.0.0.1").ok_or("allowlist parse")?;
    let client = LLMClient::new()
        .with_block_private_addresses(false)
        .with_extra_allowlist(vec![allow]);
    let model = client
        .fetch_openai_compatible_served_model(
            &oai_compat_config(Some(&format!("http://{addr}/flaky/v1"))),
            true,
        )
        .await?;
    assert_eq!(model, "qwen2.5-coder");
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    server.abort();
    Ok(())
}
