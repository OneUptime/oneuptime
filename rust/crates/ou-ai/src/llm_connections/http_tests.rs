use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use ou_security_connectors::{ConnectorTransport, HttpRequest, HttpResponse, TransportError};
use serde_json::json;

use super::*;

#[derive(Debug)]
struct ScriptedTransport {
    mode: &'static str,
    calls: AtomicUsize,
}

impl ScriptedTransport {
    fn new(mode: &'static str) -> Self {
        Self {
            mode,
            calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl ConnectorTransport for ScriptedTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        match self.mode {
            "ok_object" => Ok(HttpResponse::new(
                200,
                json!({"ok": true, "url": request.url}).to_string(),
                BTreeMap::new(),
            )),
            "ok_array" => Ok(HttpResponse::new(
                200,
                "[1,2,3]".to_string(),
                BTreeMap::new(),
            )),
            "http_500" => Ok(HttpResponse::new(
                500,
                "secret-token-xyz server error".to_string(),
                BTreeMap::new(),
            )),
            "transport_err" => Err(TransportError::new("connection reset secret-token-xyz")),
            "timeout" => {
                tokio::time::sleep(Duration::from_secs(5)).await;
                Ok(HttpResponse::new(200, "{}".to_string(), BTreeMap::new()))
            }
            "paged" => {
                let body = match n {
                    0 => json!({"data": [{"id": 1}], "has_more": true, "next_page": "p2"}),
                    1 => json!({"data": [{"id": 2}], "has_more": true, "next_page": "p2"}),
                    _ => json!({"data": [], "has_more": false}),
                };
                Ok(HttpResponse::new(200, body.to_string(), BTreeMap::new()))
            }
            "infinite_pages" => Ok(HttpResponse::new(
                200,
                json!({"data": [{"p": n}], "has_more": true, "next_page": format!("p{}", n + 1)})
                    .to_string(),
                BTreeMap::new(),
            )),
            _ => Ok(HttpResponse::new(200, "{}".to_string(), BTreeMap::new())),
        }
    }
}

#[tokio::test]
async fn llm_http_helpers_and_provider_client_cover_forms_errors_timeouts_and_paging(
) -> Result<(), Box<dyn std::error::Error>> {
    let secrets = vec!["secret-token-xyz".to_string()];
    let step = Step {
        step: "usage request",
        provider_title: "TestAI",
        secret_values: &secrets,
    };

    // 1. get_json & post_form_json success + read_object/read_array helpers
    let ok = ScriptedTransport::new("ok_object");
    let got = get_json(
        &ok,
        "https://api.example.com/v1/usage",
        &[("Authorization", "Bearer tok".to_string())],
        Some(Duration::from_secs(5)),
        step,
    )
    .await?;
    assert_eq!(got.get("ok"), Some(&json!(true)));

    let posted = post_form_json(
        &ok,
        "https://api.example.com/oauth/token",
        &[("Accept", "application/json".to_string())],
        &[("grant_type", "client_credentials")],
        None,
        step,
    )
    .await?;
    assert_eq!(posted.get("ok"), Some(&json!(true)));

    assert!(read_object(None).is_empty());
    assert_eq!(
        read_object(Some(&json!({"a": 1}))).get("a"),
        Some(&json!(1))
    );
    assert!(read_array(None).is_empty());
    assert_eq!(read_array(Some(&json!([1, 2]))).len(), 2);

    // 2. Non-JSON-object response -> FailureKind::Other with status_code
    let arr_t = ScriptedTransport::new("ok_array");
    let err = get_json(&arr_t, "https://api.example.com", &[], None, step)
        .await
        .err()
        .ok_or("expected error")?;
    assert_eq!(err.kind, FailureKind::Other);
    assert_eq!(err.status_code, Some(200));

    // 3. HTTP 500 redacts secrets
    let http_err_t = ScriptedTransport::new("http_500");
    let err = get_json(&http_err_t, "https://api.example.com", &[], None, step)
        .await
        .err()
        .ok_or("expected http error")?;
    assert!(!err.message.contains("secret-token-xyz"));

    // 4. Transport error redacts secrets
    let net_t = ScriptedTransport::new("transport_err");
    let err = get_json(&net_t, "https://api.example.com", &[], None, step)
        .await
        .err()
        .ok_or("expected transport error")?;
    assert!(!err.message.contains("secret-token-xyz"));

    // 5. Timeout (1ms request timeout + 1s guard) -> Unavailable
    let slow_t = ScriptedTransport::new("timeout");
    let err = get_json(
        &slow_t,
        "https://api.example.com",
        &[],
        Some(Duration::from_millis(1)),
        step,
    )
    .await
    .err()
    .ok_or("expected timeout error")?;
    assert_eq!(err.kind, FailureKind::Unavailable);
    assert!(err.message.contains("timed out"));

    // 6. ProviderClient Debug, get without query, list_report_buckets same-cursor stop & max_pages cap
    let paged_t = ScriptedTransport::new("paged");
    let mut client = ProviderClient {
        transport: &paged_t,
        base_url: "https://api.example.com/v1".to_string(),
        headers: vec![("x-api-key", "secret-token-xyz".to_string())],
        timeout: Some(Duration::from_secs(5)),
        provider_title: "TestAI",
        secret_values: secrets.clone(),
        requests: 0,
    };
    let dbg = format!("{client:?}");
    assert!(dbg.contains("ProviderClient"));
    assert!(!dbg.contains("secret-token-xyz"));

    let mut ok_client = ProviderClient {
        transport: &ok,
        base_url: "https://api.example.com/v1".to_string(),
        headers: Vec::new(),
        timeout: Some(Duration::from_secs(5)),
        provider_title: "TestAI",
        secret_values: Vec::new(),
        requests: 0,
    };
    let _ = ok_client.get("/health", "", "health").await?;
    let buckets = client
        .list_report_buckets("/usage", &[("bucket", "day".to_string())], 10, "usage")
        .await?;
    assert_eq!(buckets.len(), 2);

    let inf_t = ScriptedTransport::new("infinite_pages");
    let mut capped = ProviderClient {
        transport: &inf_t,
        base_url: "https://api.example.com/v1".to_string(),
        headers: Vec::new(),
        timeout: Some(Duration::from_secs(5)),
        provider_title: "TestAI",
        secret_values: Vec::new(),
        requests: 0,
    };
    let capped_buckets = capped
        .list_report_buckets("/usage", &[], 3, "usage")
        .await?;
    assert_eq!(capped_buckets.len(), 3);
    assert_eq!(capped.requests, 3);
    Ok(())
}
