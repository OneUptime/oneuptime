//! Behaviour pinned to the Node code each middleware ports, and the edges the
//! broad suite in `security_suite.rs` does not reach.

use axum::body::{to_bytes, Body};
use axum::http::{Request, Response, StatusCode};
use axum::middleware::from_fn;
use axum::routing::post;
use axum::Router;
use ou_config::EnvSource;
use ou_security::*;
use std::sync::Arc;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// `normalizeIpCandidate` (`ClientIp.ts`) answers `null` for anything that is not
/// an IP literal; it never throws, whatever the candidate holds.
#[test]
fn a_candidate_with_text_after_an_ffff_prefix_is_refused_not_a_panic() -> TestResult {
    // "é" is two bytes, so byte 7 falls inside it.
    for candidate in ["::ffffé1", "::fffféé", "\"::ffffé\""] {
        let outcome = std::panic::catch_unwind(|| normalize_ip_candidate(Some(candidate)));
        assert_eq!(outcome.ok(), Some(None), "{candidate:?}");
    }
    // The prefix is still taken off a mapped IPv4 address, in any case.
    assert_eq!(
        normalize_ip_candidate(Some("::FFFF:203.0.113.7")).as_deref(),
        Some("203.0.113.7")
    );
    // An `::ffff:` address that is not a dotted quad stays the IPv6 address it is.
    assert_eq!(
        normalize_ip_candidate(Some("::ffff:abcd")).as_deref(),
        Some("::ffff:abcd")
    );
    Ok(())
}

async fn json_body(
    response: Response<Body>,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let bytes = to_bytes(response.into_body(), 1 << 20).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn cluster_key_app(auth: Arc<ClusterKeyAuthorization>) -> Router {
    Router::new()
        .route("/internal", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            auth.clone().authorize_request(req, next)
        }))
}

fn cluster_key_auth(secret: &str) -> Arc<ClusterKeyAuthorization> {
    let store = Arc::new(InMemoryRateLimitStore::new());
    Arc::new(ClusterKeyAuthorization::new(
        Some(secret.to_string()),
        "install-signing-key",
        Arc::new(WrongClusterKeyLimit::new(store)),
        ClientIpResolver::default(),
    ))
}

/// `Response.sendErrorResponse` answers `{ "message": ... }`; every refusal these
/// middlewares port from it says what it says under `message`.
#[tokio::test]
async fn refusals_carry_their_text_under_message_as_send_error_response_does() -> TestResult {
    let app = cluster_key_app(cluster_key_auth("a-long-random-cluster-key"));
    let response = app
        .oneshot(Request::post("/internal").body(Body::empty())?)
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        json_body(response).await?,
        serde_json::json!({
            "message": "Cluster key not found. OneUptime's services send it in the \"clusterkey\" request header."
        })
    );

    let limiter = IdentityRateLimit::new(
        Arc::new(InMemoryRateLimitStore::new()),
        IdentityRateLimitConfig::default(),
    );
    let mut refusal = None;
    for _ in 0..100 {
        refusal = limiter
            .enforce(
                IdentityRateLimitBucket::Login,
                "someone@example.com",
                "203.0.113.9",
            )
            .await;
        if refusal.is_some() {
            break;
        }
    }
    let refusal = refusal.ok_or("the login limit never refused")?;
    assert_eq!(refusal.status(), StatusCode::TOO_MANY_REQUESTS);
    let body = json_body(refusal).await?;
    assert_eq!(
        body.get("message").and_then(|m| m.as_str()),
        Some(IdentityRateLimitBucket::Login.refusal_messages().0)
    );
    assert!(body.get("error").is_none(), "{body}");
    Ok(())
}

/// `TelemetryIngestionDisabled.ts` reads `DISABLE_TELEMETRY_INGESTION` with
/// `parseBooleanEnvVar` (trimmed, any case, only "true" or "false") and answers a
/// request with `Response.sendEmptySuccessResponse`: `200` and `{}`.
#[tokio::test]
async fn disabled_ingestion_reads_its_switch_as_node_does_and_answers_an_empty_object() -> TestResult
{
    for (raw, disabled) in [
        ("true", true),
        ("TRUE", true),
        (" True ", true),
        ("false", false),
        ("1", false),
        ("yes", false),
        ("", false),
    ] {
        let gate = TelemetryIngestionDisabled::from_env(&EnvSource::from_pairs([(
            "DISABLE_TELEMETRY_INGESTION",
            raw,
        )]));
        assert_eq!(gate.disabled, disabled, "{raw:?}");
    }
    assert!(
        !TelemetryIngestionDisabled::from_env(&EnvSource::from_pairs(Vec::<(&str, &str)>::new()))
            .disabled
    );

    let gate = TelemetryIngestionDisabled::new(true);
    let app = Router::new()
        .route("/otlp/v1/logs", post(|| async { StatusCode::ACCEPTED }))
        .layer(from_fn(move |req, next| gate.handle(req, next)));
    let response = app
        .oneshot(Request::post("/otlp/v1/logs").body(Body::from("{}"))?)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json_body(response).await?, serde_json::json!({}));
    Ok(())
}

/// `getPresentedClusterKey` (`ClusterKeyAuthorization.ts`) takes the first of
/// `clusterkey` and `x-clusterkey` that holds a value: an empty header is no key.
#[tokio::test]
async fn an_empty_cluster_key_header_is_no_key_and_the_prefixed_one_is_read() -> TestResult {
    let auth = cluster_key_auth("a-long-random-cluster-key");
    let app = cluster_key_app(auth.clone());

    let only_empty = app
        .clone()
        .oneshot(
            Request::post("/internal")
                .header("clusterkey", "")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(only_empty.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        json_body(only_empty).await?["message"],
        "Cluster key not found. OneUptime's services send it in the \"clusterkey\" request header."
    );

    let empty_then_prefixed = app
        .oneshot(
            Request::post("/internal")
                .header("clusterkey", "")
                .header("x-clusterkey", auth.expected_wire_key())
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(empty_then_prefixed.status(), StatusCode::OK);

    let mut headers = axum::http::HeaderMap::new();
    headers.insert("clusterkey", axum::http::HeaderValue::from_static(""));
    assert_eq!(
        ClusterKeyAuthorization::presented_cluster_key(&headers),
        None
    );
    Ok(())
}
