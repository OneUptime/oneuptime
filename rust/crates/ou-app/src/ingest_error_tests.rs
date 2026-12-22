//! Edge-case and warning/error tests for `ingest.rs` (`telemetry_ingestion_disabled`,
//! `queue_shedder_settings`, `GoogleJwksOidcVerifier` throttling/extension, `VerifiedOidcTokenCache`).

use super::{
    queue_shedder_settings, telemetry_ingestion_disabled, GoogleJwksFetchResponse,
    GoogleJwksFetcher, GoogleJwksOidcVerifier, VerifiedOidcTokenCache,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_ingest::auth::{GcpOidcVerifier, OidcClaims, OidcVerifyError};
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;

#[derive(Debug)]
struct StaticFetcher {
    next: Mutex<Result<GoogleJwksFetchResponse, String>>,
}

#[async_trait]
impl GoogleJwksFetcher for StaticFetcher {
    async fn fetch(&self) -> Result<GoogleJwksFetchResponse, String> {
        self.next.lock().clone()
    }
}

#[tokio::test]
async fn ingest_env_warnings_oidc_throttling_and_cache_edge_cases() {
    crate::test_logged();

    // 1. Env warnings on invalid DISABLE_TELEMETRY_INGESTION and queue shedder settings
    let bad_env = EnvSource::from_pairs([
        ("DISABLE_TELEMETRY_INGESTION", "maybe"),
        ("TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT", "-5"),
        ("TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT", "999"),
    ]);
    assert!(!telemetry_ingestion_disabled(&bad_env));
    let shed = queue_shedder_settings(&bad_env);
    assert!(shed.project_queue_limit > 0);
    assert!(shed.valkey_memory_limit_percent <= 100);

    // 2. VerifiedOidcTokenCache duplicate update + zero-cap clear path
    let mut cache = VerifiedOidcTokenCache::new(1);
    let claims = OidcClaims {
        audience: "https://example.com".to_string(),
        email: "sa@example.iam.gserviceaccount.com".to_string(),
    };
    cache.insert("h1".to_string(), claims.clone(), 2000.0);
    cache.insert("h1".to_string(), claims.clone(), 3000.0);
    assert!(cache.get_valid("h1", 2500.0).is_some());
    cache.order.clear();
    cache.insert("h2".to_string(), claims, 3000.0);
    assert!(cache.get_valid("h2", 2500.0).is_some());

    // 3. GoogleJwksOidcVerifier: throttled warning + record_fetch_failure with existing keys
    //    (covers lines 631-632, 646, and Unavailable backoff warning!)
    let now = DateTime::<Utc>::from_timestamp(1_760_000_000, 0).unwrap_or_else(Utc::now);
    let fetcher = Arc::new(StaticFetcher {
        next: Mutex::new(Err("transient dns error".to_string())),
    });
    let verifier = GoogleJwksOidcVerifier::with_fetcher_and_clock(
        Arc::clone(&fetcher) as Arc<dyn GoogleJwksFetcher>,
        Arc::new(move || now),
        8,
    );
    verifier.log_unavailable_throttled(now, "initial outage");
    verifier.log_unavailable_throttled(now, "suppressed repeat");

    // Seed an existing key with future expiry, then call record_fetch_failure so existing > extend_until branch runs!
    let jwk_body = serde_json::to_vec(&json!({
        "keys": [{
            "kty": "RSA",
            "kid": "k-1",
            "use": "sig",
            "alg": "RS256",
            "n": "AQAB",
            "e": "AQAB"
        }]
    }))
    .unwrap_or_default();
    *fetcher.next.lock() = Ok(GoogleJwksFetchResponse {
        status: 200,
        body: jwk_body,
        cache_control: Some("public, max-age=3600".to_string()),
    });
    assert!(verifier.fetch_and_update(now).await);
    assert!(verifier.record_fetch_failure(now, "outage with warm keys".to_string()));
    assert!(matches!(
        verifier.verify_for_stream("not.valid.jwt").await,
        Err(OidcVerifyError::Invalid(_))
    ));
}
