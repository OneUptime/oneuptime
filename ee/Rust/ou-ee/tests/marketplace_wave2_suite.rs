//! Wave 2 Cloud & Vercel Marketplace parity suite (`#13902`):
//! - Production `HttpMarketplacePurchaseResolver` for AWS (`ResolveCustomer` + SigV4),
//!   Azure (SaaS Fulfillment `resolve`), and GCP (RS256 signup JWT + Procurement API)
//! - Real Azure AD & GCP Pub/Sub OIDC RS256 JWT verification via runtime-generated RSA JWKS
//! - Pub/Sub base64 envelope decoding and full Vercel/Azure/GCP/AWS lifecycle webhooks + replay protection
//! - Atomic single-claim-per-purchase, claim token/cookie clearing, existing project selection,
//!   and new project creation in `complete_claim_target` / `POST /marketplace/purchase/complete`.

#[path = "support/identity.rs"]
mod identity;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::{Body, Bytes};
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{Header, Identities};
use ou_config::EnvSource;
use ou_ee::marketplace::{
    build_cloud_marketplace_api_router, build_pg_cloud_marketplace_api_router,
    parse_gcp_pubsub_event, sign_vercel_webhook_payload, CloudMarketplaceKind,
    CloudMarketplaceState, CompleteClaimError, HttpMarketplacePurchaseResolver,
    MarketplacePurchaseResolver, MarketplaceTokenRefusal, OidcJwtVerifier, OidcVerifyError,
    PgCloudMarketplaceState, PgMarketplaceStore, ResolvedMarketplacePurchase, SelfHostedUsageStore,
    AWS_EVENTS_SECRET_HEADER, AZURE_MARKETPLACE_API_RESOURCE_ID, MARKETPLACE_CLAIM_COOKIE,
};
use ou_ee::marketplace_clients::VERCEL_MARKETPLACE_ISSUER;
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Minimal DER TLV reader to extract RSA `(n, e)` components from an SPKI public key generated at runtime.
fn read_tlv(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *data.first()?;
    let b = *data.get(1)?;
    let (len, hdr) = if b < 0x80 {
        (b as usize, 2)
    } else {
        let n = (b & 0x7F) as usize;
        let mut l = 0usize;
        for &x in data.get(2..2 + n)? {
            l = (l << 8) | (x as usize);
        }
        (l, 2 + n)
    };
    Some((tag, data.get(hdr..hdr + len)?, data.get(hdr + len..)?))
}

struct EphemeralRsaSigner {
    kp: RsaKeyPair,
    n_b64: String,
    e_b64: String,
}

impl EphemeralRsaSigner {
    fn generate() -> TestResult<Self> {
        let pdk = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let pkcs8 = pdk.as_der()?;
        let kp = RsaKeyPair::from_pkcs8(pkcs8.as_ref())?;
        let spki = pdk.public_key().as_der()?;
        let (_, seq, _) = read_tlv(spki.as_ref()).ok_or("spki seq")?;
        let (_, _, after_alg) = read_tlv(seq).ok_or("alg seq")?;
        let (_, bit_str, _) = read_tlv(after_alg).ok_or("bitstring")?;
        let (_, pkcs1_seq, _) = read_tlv(bit_str.get(1..).ok_or("unused bits")?).ok_or("pkcs1")?;
        let (_, n_raw, after_n) = read_tlv(pkcs1_seq).ok_or("modulus")?;
        let (_, e_raw, _) = read_tlv(after_n).ok_or("exponent")?;
        let n_trimmed = n_raw.strip_prefix(&[0u8]).unwrap_or(n_raw);
        let e_trimmed = e_raw.strip_prefix(&[0u8]).unwrap_or(e_raw);
        Ok(Self {
            kp,
            n_b64: URL_SAFE_NO_PAD.encode(n_trimmed),
            e_b64: URL_SAFE_NO_PAD.encode(e_trimmed),
        })
    }

    fn jwks_json(&self, kid: &str) -> Value {
        json!({
            "keys": [
                { "kty": "EC", "kid": "ignored-ec" },
                { "kty": "RSA", "kid": "incomplete-rsa" },
                { "kty": "RSA", "kid": "bad-b64-rsa", "n": "!!!", "e": "AQAB" },
                { "kty": "RSA", "kid": kid, "alg": "RS256", "use": "sig", "n": self.n_b64, "e": self.e_b64 }
            ]
        })
    }

    fn sign_raw_parts(&self, header_b64: &str, payload_b64: &str) -> TestResult<String> {
        let signing_input = format!("{header_b64}.{payload_b64}");
        let mut sig = vec![0u8; self.kp.public_modulus_len()];
        self.kp.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut sig,
        )?;
        Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(&sig)))
    }

    fn sign_jwt(&self, kid: &str, claims: &Value) -> TestResult<String> {
        let header = URL_SAFE_NO_PAD.encode(json!({ "alg": "RS256", "kid": kid }).to_string());
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        self.sign_raw_parts(&header, &payload)
    }
}

async fn spawn_router(app: Router) -> TestResult<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://127.0.0.1:{}", addr.port()))
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Vec<u8>>,
    content_type: Option<&str>,
) -> TestResult<(StatusCode, HeaderMap, Value)> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    if let Some(ct) = content_type {
        builder = builder.header(header::CONTENT_TYPE, ct);
    }
    let req = builder.body(match body {
        Some(b) => Body::from(b),
        None => Body::empty(),
    })?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, resp_headers, val))
}

fn extract_cookie_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::SET_COOKIE)?.to_str().ok()?;
    let pair = raw.split(';').next()?;
    let (k, v) = pair.split_once('=')?;
    (k == MARKETPLACE_CLAIM_COOKIE).then(|| v.to_string())
}

#[derive(Debug)]
struct StaticResolver(String);

#[async_trait::async_trait]
impl MarketplacePurchaseResolver for StaticResolver {
    async fn resolve(
        &self,
        _marketplace: CloudMarketplaceKind,
        _token: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal> {
        Ok(ResolvedMarketplacePurchase::new(self.0.clone()))
    }
}

#[tokio::test]
async fn production_resolvers_and_oidc_verifier_end_to_end() -> TestResult {
    let signer = Arc::new(EphemeralRsaSigner::generate()?);
    let jwks_payload = signer.jwks_json("k1");

    // Local mock server simulating AWS Metering, Azure OAuth + SaaS Fulfillment, GCP JWKS + Procurement.
    let mock_app = Router::new()
        .route(
            "/jwks",
            get({
                let jwks = jwks_payload.clone();
                move || {
                    let j = jwks.clone();
                    async move { (StatusCode::OK, Json(j)) }
                }
            }),
        )
        .route("/jwks-bad-status", get(|| async { StatusCode::INTERNAL_SERVER_ERROR }))
        .route("/jwks-bad-json", get(|| async { (StatusCode::OK, Json(json!({ "noKeys": true }))) }))
        .route("/jwks-non-json", get(|| async { (StatusCode::OK, "not-json") }))
        .route("/aws-non-json", post(|| async { (StatusCode::OK, "not-json") }))
        .route("/azure/token-non-json", post(|| async { (StatusCode::OK, "not-json") }))
        .route(
            "/azure-non-json/saas/subscriptions/resolve",
            post(|| async { (StatusCode::OK, "not-json") }),
        )
        .route(
            "/aws",
            post(|headers: HeaderMap, raw: Bytes| async move {
                let body: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let target = headers
                    .get("x-amz-target")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if !auth.starts_with("AWS4-HMAC-SHA256 ") || target != "AWSMPMeteringService.ResolveCustomer" {
                    return (StatusCode::FORBIDDEN, Json(json!({ "__type": "AccessDenied" })));
                }
                match body.get("RegistrationToken").and_then(Value::as_str).unwrap_or("") {
                    "ok-license" => (
                        StatusCode::OK,
                        Json(json!({
                            "CustomerAWSAccountId": "111122223333",
                            "ProductCode": "prod-oneuptime",
                            "LicenseArn": "arn:aws:license-manager::111122223333:license:l-abc"
                        })),
                    ),
                    "ok-agreement" => (
                        StatusCode::OK,
                        Json(json!({
                            "CustomerAWSAccountId": "111122223333",
                            "ProductCode": "prod-oneuptime",
                            "LicenseArn": "arn:aws:license-manager::111122223333:license:l-agmt",
                            "Metadata": { "AgreementId": "agmt-123" }
                        })),
                    ),
                    "ok-account" => (
                        StatusCode::OK,
                        Json(json!({
                            "CustomerAWSAccountId": "111122223333",
                            "ProductCode": "prod-oneuptime"
                        })),
                    ),
                    "wrong-product" => (
                        StatusCode::OK,
                        Json(json!({
                            "CustomerAWSAccountId": "111122223333",
                            "ProductCode": "prod-other"
                        })),
                    ),
                    "expired" => (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "__type": "ExpiredTokenException" })),
                    ),
                    "server-err" => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "__type": "InternalServiceErrorException" })),
                    ),
                    _ => (StatusCode::OK, Json(json!({ "ProductCode": "prod-oneuptime" }))),
                }
            }),
        )
        .route(
            "/azure/token",
            post(|body: String| async move {
                if body.contains("client_secret=bad-secret") {
                    return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "invalid_client" })));
                }
                if body.contains("client_secret=no-token") {
                    return (StatusCode::OK, Json(json!({})));
                }
                (StatusCode::OK, Json(json!({ "access_token": "az-access-tok" })))
            }),
        )
        .route(
            "/azure/saas/subscriptions/resolve",
            post(|headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth != "Bearer az-access-tok" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({})));
                }
                match headers
                    .get("x-ms-marketplace-token")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                {
                    "az-ok" => (StatusCode::OK, Json(json!({ "id": "az-sub-1" }))),
                    "az-nested" => (StatusCode::OK, Json(json!({ "subscription": { "id": "az-sub-2" } }))),
                    "az-expired" => (StatusCode::BAD_REQUEST, Json(json!({ "message": "expired" }))),
                    "az-500" => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({}))),
                    _ => (StatusCode::OK, Json(json!({}))),
                }
            }),
        )
        .route(
            "/gcp/providers/{provider}/accounts/{account}",
            get(|axum::extract::Path((_p, account)): axum::extract::Path<(String, String)>| async move {
                match account.as_str() {
                    "gcp-acct-ok" => StatusCode::OK,
                    "gcp-acct-missing" => StatusCode::NOT_FOUND,
                    _ => StatusCode::INTERNAL_SERVER_ERROR,
                }
            }),
        );

    let base = spawn_router(mock_app).await?;
    let verifier = Arc::new(OidcJwtVerifier::default());
    assert!(format!("{verifier:?}").contains("OidcJwtVerifier"));

    // 1. OidcJwtVerifier edge cases (malformed, alg, kid, unknown kid, sig, exp, nbf, iss, aud, fetch error).
    let now = Utc::now();
    let jwks_url = format!("{base}/jwks");
    let iss = vec!["https://issuer.test".to_string()];
    let aud = vec!["aud.test".to_string()];
    assert!(matches!(
        verifier
            .verify_rs256("not-a-jwt", &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid(_))
    ));
    let hs256_hdr = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","kid":"k1"}"#);
    assert!(matches!(
        verifier
            .verify_rs256(&format!("{hs256_hdr}.e30.sig"), &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid(_))
    ));
    let no_kid_hdr = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256"}"#);
    assert!(matches!(
        verifier
            .verify_rs256(&format!("{no_kid_hdr}.e30.sig"), &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid(_))
    ));
    let unknown_kid_jwt = signer.sign_jwt("unknown-kid", &json!({"iss":"https://issuer.test","aud":"aud.test","exp": (now + ChronoDuration::hours(1)).timestamp()}))?;
    assert!(matches!(
        verifier
            .verify_rs256(&unknown_kid_jwt, &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("unknown kid"))
    ));
    assert!(matches!(
        verifier
            .verify_rs256(
                &unknown_kid_jwt,
                &format!("{base}/jwks-bad-status"),
                &iss,
                &aud,
                now
            )
            .await,
        Err(OidcVerifyError::FetchFailed)
    ));
    assert!(matches!(
        verifier
            .verify_rs256(
                &unknown_kid_jwt,
                &format!("{base}/jwks-bad-json"),
                &iss,
                &aud,
                now
            )
            .await,
        Err(OidcVerifyError::FetchFailed)
    ));
    assert!(matches!(
        verifier
            .verify_rs256(
                &unknown_kid_jwt,
                &format!("{base}/jwks-non-json"),
                &iss,
                &aud,
                now
            )
            .await,
        Err(OidcVerifyError::FetchFailed)
    ));
    assert!(matches!(
        verifier
            .verify_rs256(&unknown_kid_jwt, "http://127.0.0.1:1/jwks", &iss, &aud, now)
            .await,
        Err(OidcVerifyError::FetchFailed)
    ));
    assert!(matches!(
        verifier
            .verify_rs256("!!!.e30.sig", &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("invalid header base64"))
    ));
    let non_json_hdr = URL_SAFE_NO_PAD.encode("not-json");
    assert!(matches!(
        verifier
            .verify_rs256(
                &format!("{non_json_hdr}.e30.sig"),
                &jwks_url,
                &iss,
                &aud,
                now
            )
            .await,
        Err(OidcVerifyError::Invalid("invalid header json"))
    ));
    // Warm-cache miss on unknown kid triggers JWKS refresh path too.
    assert!(matches!(
        verifier
            .verify_rs256(&unknown_kid_jwt, &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("unknown kid"))
    ));
    // Valid signature + array audience + cache hit!
    let valid_arr_aud = signer.sign_jwt(
        "k1",
        &json!({
            "iss": "https://issuer.test",
            "aud": ["other", "aud.test"],
            "nbf": (now - ChronoDuration::seconds(10)).timestamp(),
            "exp": (now + ChronoDuration::hours(1)).timestamp(),
            "sub": "gcp-acct-ok"
        }),
    )?;
    assert_eq!(
        verifier
            .verify_rs256(&valid_arr_aud, &jwks_url, &iss, &aud, now)
            .await
            .map_err(|e| format!("{e:?}"))?
            .get("sub")
            .and_then(Value::as_str),
        Some("gcp-acct-ok")
    );
    // Tampered signature (valid base64url, fails RSA verify) + signed bad payload base64/json.
    let segs: Vec<&str> = valid_arr_aud.split('.').collect();
    let flipped_sig_first = if segs[2].starts_with('A') { 'B' } else { 'A' };
    let tampered = format!(
        "{}.{}.{flipped_sig_first}{}",
        segs[0],
        segs[1],
        &segs[2][1..]
    );
    assert!(matches!(
        verifier
            .verify_rs256(&tampered, &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("signature mismatch"))
    ));
    let k1_hdr = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","kid":"k1"}"#);
    let bad_pay_b64 = signer.sign_raw_parts(&k1_hdr, "!!!")?;
    assert!(matches!(
        verifier
            .verify_rs256(&bad_pay_b64, &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("invalid payload base64"))
    ));
    let bad_pay_json = signer.sign_raw_parts(&k1_hdr, &URL_SAFE_NO_PAD.encode("not-json"))?;
    assert!(matches!(
        verifier
            .verify_rs256(&bad_pay_json, &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("invalid payload json"))
    ));
    assert!(matches!(
        verifier
            .verify_rs256(&format!("{k1_hdr}.e30.!!!"), &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("invalid signature base64"))
    ));
    let bad_exp_type = signer.sign_jwt(
        "k1",
        &json!({"iss":"https://issuer.test","aud":"aud.test","exp":"not-a-number"}),
    )?;
    assert!(matches!(
        verifier
            .verify_rs256(&bad_exp_type, &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("invalid exp"))
    ));
    let bad_nbf_type = signer.sign_jwt("k1", &json!({"iss":"https://issuer.test","aud":"aud.test","exp": (now + ChronoDuration::hours(1)).timestamp(),"nbf":"not-a-number"}))?;
    assert!(matches!(
        verifier
            .verify_rs256(&bad_nbf_type, &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("invalid nbf"))
    ));
    let missing_iss = signer.sign_jwt(
        "k1",
        &json!({"aud":"aud.test","exp": (now + ChronoDuration::hours(1)).timestamp()}),
    )?;
    assert!(matches!(
        verifier
            .verify_rs256(&missing_iss, &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("missing iss"))
    ));
    let no_exp = signer.sign_jwt("k1", &json!({"iss":"https://issuer.test","aud":"aud.test"}))?;
    assert!(matches!(
        verifier
            .verify_rs256(&no_exp, &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("missing exp"))
    ));
    let expired_jwt = signer.sign_jwt("k1", &json!({"iss":"https://issuer.test","aud":"aud.test","exp": (now - ChronoDuration::seconds(5)).timestamp()}))?;
    assert_eq!(
        verifier
            .verify_rs256(&expired_jwt, &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Expired)
    );
    let future_nbf = signer.sign_jwt("k1", &json!({"iss":"https://issuer.test","aud":"aud.test","nbf": (now + ChronoDuration::seconds(60)).timestamp(),"exp": (now + ChronoDuration::hours(1)).timestamp()}))?;
    assert!(matches!(
        verifier
            .verify_rs256(&future_nbf, &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("token not yet valid"))
    ));
    let wrong_iss = signer.sign_jwt("k1", &json!({"iss":"https://other.test","aud":"aud.test","exp": (now + ChronoDuration::hours(1)).timestamp()}))?;
    assert!(matches!(
        verifier
            .verify_rs256(&wrong_iss, &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("issuer mismatch"))
    ));
    let wrong_aud = signer.sign_jwt("k1", &json!({"iss":"https://issuer.test","aud": 123,"exp": (now + ChronoDuration::hours(1)).timestamp()}))?;
    assert!(matches!(
        verifier
            .verify_rs256(&wrong_aud, &jwks_url, &iss, &aud, now)
            .await,
        Err(OidcVerifyError::Invalid("audience mismatch"))
    ));

    // 2. Production HttpMarketplacePurchaseResolver across AWS, Azure, GCP, and unconfigured/Vercel!
    let unconf =
        HttpMarketplacePurchaseResolver::from_env(&EnvSource::new(), Arc::clone(&verifier));
    assert_eq!(
        unconf.resolve(CloudMarketplaceKind::Aws, "t").await,
        Err(MarketplaceTokenRefusal::Failed)
    );
    assert_eq!(
        unconf.resolve(CloudMarketplaceKind::Azure, "t").await,
        Err(MarketplaceTokenRefusal::Failed)
    );
    assert_eq!(
        unconf.resolve(CloudMarketplaceKind::GoogleCloud, "t").await,
        Err(MarketplaceTokenRefusal::Failed)
    );
    assert_eq!(
        unconf.resolve(CloudMarketplaceKind::Vercel, "t").await,
        Err(MarketplaceTokenRefusal::Failed)
    );

    let env = EnvSource::from_pairs([
        ("AWS_MARKETPLACE_ACCESS_KEY_ID", "AKIA-TEST"),
        ("AWS_MARKETPLACE_SECRET_ACCESS_KEY", "super-aws-secret"),
        ("AWS_MARKETPLACE_PRODUCT_CODE", "prod-oneuptime"),
        ("AWS_MARKETPLACE_METERING_ENDPOINT", &format!("{base}/aws")),
        ("AZURE_MARKETPLACE_TENANT_ID", "tenant-1"),
        ("AZURE_MARKETPLACE_CLIENT_ID", "client-1"),
        ("AZURE_MARKETPLACE_CLIENT_SECRET", "super-az-secret"),
        (
            "AZURE_MARKETPLACE_TOKEN_URL",
            &format!("{base}/azure/token"),
        ),
        ("AZURE_MARKETPLACE_API_BASE_URL", &format!("{base}/azure")),
        ("GOOGLE_CLOUD_MARKETPLACE_JWKS_URL", &jwks_url),
        (
            "GOOGLE_CLOUD_MARKETPLACE_SIGNUP_ISSUER",
            "https://issuer.test",
        ),
        ("GOOGLE_CLOUD_MARKETPLACE_SIGNUP_AUDIENCE", "aud.test"),
        ("GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID", "oneuptime-prov"),
        (
            "GOOGLE_CLOUD_MARKETPLACE_PROCUREMENT_BASE_URL",
            &format!("{base}/gcp"),
        ),
        ("GOOGLE_CLOUD_MARKETPLACE_ACCESS_TOKEN", "super-gcp-tok"),
    ]);
    let resolver = HttpMarketplacePurchaseResolver::from_env(&env, Arc::clone(&verifier));
    let dbg = format!("{resolver:?}");
    assert!(!dbg.contains("super-aws-secret"));
    assert!(!dbg.contains("super-az-secret"));
    assert!(!dbg.contains("super-gcp-tok"));

    // AWS resolve cases: the license is the purchase, metered against the
    // buyer's account, and read back by its agreement (`registerBuyer`).
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::Aws, "ok-license")
            .await
            .map_err(|e| format!("{e:?}"))?,
        ResolvedMarketplacePurchase {
            external_subscription_id: "arn:aws:license-manager::111122223333:license:l-abc"
                .to_string(),
            external_customer_id: Some("111122223333".to_string()),
            external_entitlement_id: None,
        }
    );
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::Aws, "ok-agreement")
            .await
            .map_err(|e| format!("{e:?}"))?,
        ResolvedMarketplacePurchase {
            external_subscription_id: "arn:aws:license-manager::111122223333:license:l-agmt"
                .to_string(),
            external_customer_id: Some("111122223333".to_string()),
            external_entitlement_id: Some("agmt-123".to_string()),
        }
    );
    assert_eq!(
        resolver.resolve(CloudMarketplaceKind::Aws, "ok-account").await,
        Err(MarketplaceTokenRefusal::Refused(
            "AWS did not say which license this purchase is. Open OneUptime from AWS Marketplace again."
        ))
    );
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::Aws, "wrong-product")
            .await,
        Err(MarketplaceTokenRefusal::Refused(
            "This AWS Marketplace link is for a different product."
        ))
    );
    assert_eq!(
        resolver.resolve(CloudMarketplaceKind::Aws, "expired").await,
        Err(MarketplaceTokenRefusal::NotLive)
    );
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::Aws, "server-err")
            .await,
        Err(MarketplaceTokenRefusal::Failed)
    );
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::Aws, "missing-ids")
            .await,
        Err(MarketplaceTokenRefusal::Failed)
    );

    // Azure resolve cases.
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::Azure, "az-ok")
            .await
            .map_err(|e| format!("{e:?}"))?
            .external_subscription_id,
        "az-sub-1"
    );
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::Azure, "az-nested")
            .await
            .map_err(|e| format!("{e:?}"))?
            .external_subscription_id,
        "az-sub-2"
    );
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::Azure, "az-expired")
            .await,
        Err(MarketplaceTokenRefusal::NotLive)
    );
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::Azure, "az-500")
            .await,
        Err(MarketplaceTokenRefusal::Failed)
    );
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::Azure, "az-empty")
            .await,
        Err(MarketplaceTokenRefusal::Failed)
    );
    // Azure token-exchange error branches.
    let az_bad_sec = HttpMarketplacePurchaseResolver::from_env(
        &EnvSource::from_pairs([
            ("AZURE_MARKETPLACE_TENANT_ID", "t"),
            ("AZURE_MARKETPLACE_CLIENT_ID", "c"),
            ("AZURE_MARKETPLACE_CLIENT_SECRET", "bad-secret"),
            (
                "AZURE_MARKETPLACE_TOKEN_URL",
                &format!("{base}/azure/token"),
            ),
        ]),
        Arc::clone(&verifier),
    );
    assert_eq!(
        az_bad_sec
            .resolve(CloudMarketplaceKind::Azure, "az-ok")
            .await,
        Err(MarketplaceTokenRefusal::Failed)
    );
    let az_no_tok = HttpMarketplacePurchaseResolver::from_env(
        &EnvSource::from_pairs([
            ("AZURE_MARKETPLACE_TENANT_ID", "t"),
            ("AZURE_MARKETPLACE_CLIENT_ID", "c"),
            ("AZURE_MARKETPLACE_CLIENT_SECRET", "no-token"),
            (
                "AZURE_MARKETPLACE_TOKEN_URL",
                &format!("{base}/azure/token"),
            ),
        ]),
        Arc::clone(&verifier),
    );
    assert_eq!(
        az_no_tok
            .resolve(CloudMarketplaceKind::Azure, "az-ok")
            .await,
        Err(MarketplaceTokenRefusal::Failed)
    );

    // GCP resolve cases (valid, expired, invalid, missing account 404 -> NotLive, procurement 500 -> Failed).
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::GoogleCloud, &valid_arr_aud)
            .await
            .map_err(|e| format!("{e:?}"))?
            .external_subscription_id,
        "gcp-acct-ok"
    );
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::GoogleCloud, &expired_jwt)
            .await,
        Err(MarketplaceTokenRefusal::NotLive)
    );
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::GoogleCloud, &wrong_iss)
            .await,
        Err(MarketplaceTokenRefusal::Failed)
    );
    let gcp_missing_acct = signer.sign_jwt("k1", &json!({"iss":"https://issuer.test","aud":"aud.test","exp": (now + ChronoDuration::hours(1)).timestamp(),"sub":"gcp-acct-missing"}))?;
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::GoogleCloud, &gcp_missing_acct)
            .await,
        Err(MarketplaceTokenRefusal::NotLive)
    );
    let gcp_500_acct = signer.sign_jwt("k1", &json!({"iss":"https://issuer.test","aud":"aud.test","exp": (now + ChronoDuration::hours(1)).timestamp(),"sub":"gcp-acct-500"}))?;
    assert_eq!(
        resolver
            .resolve(CloudMarketplaceKind::GoogleCloud, &gcp_500_acct)
            .await,
        Err(MarketplaceTokenRefusal::Failed)
    );

    // Default endpoint/issuer branches in from_env, optional product_code/procurement,
    // transport errors, non-JSON responses, and hostless URL handling.
    let defaults_resolver = HttpMarketplacePurchaseResolver::from_env(
        &EnvSource::from_pairs([
            ("AWS_MARKETPLACE_ACCESS_KEY_ID", "AKIA"),
            ("AWS_MARKETPLACE_SECRET_ACCESS_KEY", "sec"),
            ("AZURE_MARKETPLACE_TENANT_ID", "t-def"),
            ("AZURE_MARKETPLACE_CLIENT_ID", "c-def"),
            ("AZURE_MARKETPLACE_CLIENT_SECRET", "s-def"),
            ("GOOGLE_CLOUD_MARKETPLACE_JWKS_URL", &jwks_url),
            ("HOST", "aud.test"),
        ]),
        Arc::clone(&verifier),
    );
    assert!(format!("{defaults_resolver:?}").contains("HttpMarketplacePurchaseResolver"));

    // AWS: no product_code, non-JSON response, hostless URL, portless URL, transport failure.
    let aws_no_prod = HttpMarketplacePurchaseResolver::from_env(
        &EnvSource::from_pairs([
            ("AWS_MARKETPLACE_ACCESS_KEY_ID", "AKIA"),
            ("AWS_MARKETPLACE_SECRET_ACCESS_KEY", "sec"),
            ("AWS_MARKETPLACE_METERING_ENDPOINT", &format!("{base}/aws")),
        ]),
        Arc::clone(&verifier),
    );
    assert_eq!(
        aws_no_prod
            .resolve(CloudMarketplaceKind::Aws, "ok-license")
            .await
            .map_err(|e| format!("{e:?}"))?
            .external_subscription_id,
        "arn:aws:license-manager::111122223333:license:l-abc"
    );
    for ep in [
        format!("{base}/aws-non-json"),
        "data:text/plain,nohost".to_string(),
        "http://127.0.0.1/aws".to_string(),
        "http://127.0.0.1:1/aws".to_string(),
    ] {
        let r = HttpMarketplacePurchaseResolver::from_env(
            &EnvSource::from_pairs([
                ("AWS_MARKETPLACE_ACCESS_KEY_ID", "AKIA"),
                ("AWS_MARKETPLACE_SECRET_ACCESS_KEY", "sec"),
                ("AWS_MARKETPLACE_METERING_ENDPOINT", ep.as_str()),
            ]),
            Arc::clone(&verifier),
        );
        assert_eq!(
            r.resolve(CloudMarketplaceKind::Aws, "ok-license").await,
            Err(MarketplaceTokenRefusal::Failed)
        );
    }

    // Azure: token transport error, token non-JSON, resolve transport error, resolve non-JSON.
    for (tok_url, api_base) in [
        (
            "http://127.0.0.1:1/azure/token".to_string(),
            format!("{base}/azure"),
        ),
        (
            format!("{base}/azure/token-non-json"),
            format!("{base}/azure"),
        ),
        (
            format!("{base}/azure/token"),
            "http://127.0.0.1:1".to_string(),
        ),
        (
            format!("{base}/azure/token"),
            format!("{base}/azure-non-json"),
        ),
    ] {
        let r = HttpMarketplacePurchaseResolver::from_env(
            &EnvSource::from_pairs([
                ("AZURE_MARKETPLACE_TENANT_ID", "t"),
                ("AZURE_MARKETPLACE_CLIENT_ID", "c"),
                ("AZURE_MARKETPLACE_CLIENT_SECRET", "s"),
                ("AZURE_MARKETPLACE_TOKEN_URL", tok_url.as_str()),
                ("AZURE_MARKETPLACE_API_BASE_URL", api_base.as_str()),
            ]),
            Arc::clone(&verifier),
        );
        assert_eq!(
            r.resolve(CloudMarketplaceKind::Azure, "az-ok").await,
            Err(MarketplaceTokenRefusal::Failed)
        );
    }

    // GCP: without procurement API succeeds directly; unreachable procurement API returns Failed.
    let gcp_no_proc = HttpMarketplacePurchaseResolver::from_env(
        &EnvSource::from_pairs([
            ("GOOGLE_CLOUD_MARKETPLACE_JWKS_URL", jwks_url.as_str()),
            (
                "GOOGLE_CLOUD_MARKETPLACE_SIGNUP_ISSUER",
                "https://issuer.test",
            ),
            ("GOOGLE_CLOUD_MARKETPLACE_SIGNUP_AUDIENCE", "aud.test"),
        ]),
        Arc::clone(&verifier),
    );
    assert_eq!(
        gcp_no_proc
            .resolve(CloudMarketplaceKind::GoogleCloud, &valid_arr_aud)
            .await
            .map_err(|e| format!("{e:?}"))?
            .external_subscription_id,
        "gcp-acct-ok"
    );
    let gcp_bad_proc = HttpMarketplacePurchaseResolver::from_env(
        &EnvSource::from_pairs([
            ("GOOGLE_CLOUD_MARKETPLACE_JWKS_URL", jwks_url.as_str()),
            (
                "GOOGLE_CLOUD_MARKETPLACE_SIGNUP_ISSUER",
                "https://issuer.test",
            ),
            ("GOOGLE_CLOUD_MARKETPLACE_SIGNUP_AUDIENCE", "aud.test"),
            ("GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID", "prov"),
            (
                "GOOGLE_CLOUD_MARKETPLACE_PROCUREMENT_BASE_URL",
                "http://127.0.0.1:1",
            ),
            ("GOOGLE_CLOUD_MARKETPLACE_ACCESS_TOKEN", "tok"),
        ]),
        Arc::clone(&verifier),
    );
    assert_eq!(
        gcp_bad_proc
            .resolve(CloudMarketplaceKind::GoogleCloud, &valid_arr_aud)
            .await,
        Err(MarketplaceTokenRefusal::Failed)
    );

    // parse_gcp_pubsub_event defaults missing eventType to ENTITLEMENT_ACTIVE.
    let default_ev = parse_gcp_pubsub_event(&json!({ "entitlement": { "id": "e1" } }))
        .ok_or("expected default gcp event")?;
    assert_eq!(default_ev.event_type, "ENTITLEMENT_ACTIVE");

    Ok(())
}

#[tokio::test]
async fn pg_marketplace_webhooks_oidc_replay_and_atomic_claims_13902() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let signer = Arc::new(EphemeralRsaSigner::generate()?);
    let jwks = signer.jwks_json("k1");
    let jwks_app = Router::new().route(
        "/jwks",
        get(move || {
            let j = jwks.clone();
            async move { (StatusCode::OK, Json(j)) }
        }),
    );
    let jwks_base = spawn_router(jwks_app).await?;
    let jwks_url = format!("{jwks_base}/jwks");

    let store = PgMarketplaceStore::new(pool.clone());
    let project_a = Uuid::new_v4();
    let project_already_mp = Uuid::new_v4();
    let project_vercel = Uuid::new_v4();
    let buyer_id = Uuid::new_v4();
    let vercel_member_id = Uuid::new_v4();

    for (pid, name, slug, billing_mp) in [
        (project_a, "Target Project A", "mp-target-a", None),
        (project_already_mp, "Already MP", "mp-already", Some("aws")),
        (project_vercel, "Vercel Linked", "mp-vercel", Some("vercel")),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "billingMarketplace", "paymentProviderSubscriptionStatus")
               VALUES ($1, 1, $2, $3, $4, 'active')"#,
        )
        .bind(pid)
        .bind(name)
        .bind(slug)
        .bind(billing_mp)
        .execute(&pool)
        .await?;
    }
    for (uid, email, slug) in [
        (buyer_id, "buyer@wave2mp.test", "buyer-w2mp"),
        (vercel_member_id, "leaver@vercel.test", "leaver-vercel"),
    ] {
        sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, $2, $3)"#)
            .bind(uid)
            .bind(email)
            .bind(slug)
            .execute(&pool)
            .await?;
    }
    let v_team_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Dev', 'v-dev')"#)
        .bind(v_team_id)
        .bind(project_vercel)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "TeamMember" (_id, version, "teamId", "projectId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4())
        .bind(v_team_id)
        .bind(project_vercel)
        .bind(vercel_member_id)
        .execute(&pool)
        .await?;

    let ids = Identities::new();
    let p_a_str = ids.known_project(&project_a.to_string());
    ids.grant(&buyer_id.to_string(), p_a_str, &["ProjectOwner"])?;
    let buyer = ids.session_of(&buyer_id.to_string(), false)?;

    let env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("HOST", "oneuptime.test"),
        ("HTTP_PROTOCOL", "https"),
        ("AWS_MARKETPLACE_EVENTS_SECRET", "aws-wh-sec"),
        ("AZURE_MARKETPLACE_TENANT_ID", "az-tenant-1"),
        ("AZURE_MARKETPLACE_CLIENT_ID", "az-client-1"),
        ("AZURE_MARKETPLACE_JWKS_URL", &jwks_url),
        (
            "GOOGLE_CLOUD_MARKETPLACE_PUSH_AUDIENCE",
            "https://oneuptime.test/api/marketplace/google-cloud/events",
        ),
        (
            "GOOGLE_CLOUD_MARKETPLACE_PUSH_SERVICE_ACCOUNT",
            "pubsub-push@oneuptime.iam.gserviceaccount.com",
        ),
        ("GOOGLE_CLOUD_MARKETPLACE_OIDC_JWKS_URL", &jwks_url),
        ("GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID", "oneuptime-provider"),
        ("VERCEL_MARKETPLACE_CLIENT_SECRET", "vercel-client-sec"),
        ("VERCEL_MARKETPLACE_OIDC_TOKEN", "vercel-oidc-tok"),
    ]);
    let mut state = PgCloudMarketplaceState::from_env(store.clone(), &env);
    state.purchase_resolver = Arc::new(StaticResolver("aws-purchase-atomic-1".to_string()));
    let state = Arc::new(state);
    let app = build_pg_cloud_marketplace_api_router(Arc::clone(&state), ids.auth());

    // ---- 1. Atomic Single-Claim-Per-Purchase (existing project, invalid choices, second-claim refusal, new project) ----
    let (st, hdrs, _) = send(
        &app,
        "POST",
        "/marketplace/aws/register",
        &[],
        Some(b"x-amzn-marketplace-token=tok1".to_vec()),
        Some("application/x-www-form-urlencoded"),
    )
    .await?;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let tok1 = extract_cookie_token(&hdrs).ok_or("missing claim cookie")?;
    let cookie1: Header = (
        "cookie",
        Box::leak(format!("{MARKETPLACE_CLAIM_COOKIE}={tok1}").into_boxed_str()),
    );

    // Bad JSON, invalid projectId, missing projectId, already marketplace-billed project -> 400!
    assert_eq!(
        send(
            &app,
            "POST",
            "/marketplace/purchase/complete",
            &[buyer, cookie1],
            Some(b"{bad".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/marketplace/purchase/complete",
            &[buyer, cookie1],
            Some(serde_json::to_vec(&json!({"projectId": "not-uuid"}))?),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/marketplace/purchase/complete",
            &[buyer, cookie1],
            Some(serde_json::to_vec(
                &json!({"projectId": Uuid::new_v4().to_string()})
            )?),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/marketplace/purchase/complete",
            &[buyer, cookie1],
            Some(serde_json::to_vec(
                &json!({"projectId": project_already_mp.to_string()})
            )?),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Empty / oversized new project name -> 400!
    assert_eq!(
        send(
            &app,
            "POST",
            "/marketplace/purchase/complete",
            &[buyer, cookie1],
            Some(serde_json::to_vec(&json!({"projectName": "   "}))?),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/marketplace/purchase/complete",
            &[buyer, cookie1],
            Some(serde_json::to_vec(
                &json!({"projectName": "x".repeat(101)})
            )?),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Valid first claim linking existing project_a -> 200 OK, clears Set-Cookie & claimTokenHash!
    let (st, comp_hdrs, comp_body) = send(
        &app,
        "POST",
        "/marketplace/purchase/complete",
        &[buyer, cookie1],
        Some(serde_json::to_vec(
            &json!({"projectId": project_a.to_string()}),
        )?),
        Some("application/json"),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(comp_body["completed"], json!(true));
    assert_eq!(comp_body["projectId"], json!(project_a.to_string()));
    assert!(comp_hdrs
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| c.contains("Max-Age=0")));

    // Second claim using same cookie -> 403 (claim token invalidated!)
    assert_eq!(
        send(
            &app,
            "POST",
            "/marketplace/purchase/complete",
            &[buyer, cookie1],
            None,
            None
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    // Even if a raced claim token existed for the same subscription, atomic WHERE linkedAt IS NULL refuses with 409!
    let raced_tok = store
        .record_claim(
            CloudMarketplaceKind::Aws,
            &ResolvedMarketplacePurchase::new("aws-purchase-atomic-1"),
        )
        .await?;
    let raced_cookie: Header = (
        "cookie",
        Box::leak(format!("{MARKETPLACE_CLAIM_COOKIE}={raced_tok}").into_boxed_str()),
    );
    let (st, _, conflict) = send(
        &app,
        "POST",
        "/marketplace/purchase/complete",
        &[buyer, raced_cookie],
        Some(serde_json::to_vec(
            &json!({"projectName": "Should Not Be Claimed"}),
        )?),
        Some("application/json"),
    )
    .await?;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(conflict["error"]
        .as_str()
        .is_some_and(|e| e.contains("already been claimed")));

    // Claiming a new purchase by creating a new project (`newProject` and `projectName`).
    let tok_new = store
        .record_claim(
            CloudMarketplaceKind::Azure,
            &ResolvedMarketplacePurchase::new("az-sub-new-proj"),
        )
        .await?;
    let cookie_new: Header = (
        "cookie",
        Box::leak(format!("{MARKETPLACE_CLAIM_COOKIE}={tok_new}").into_boxed_str()),
    );
    let (st, _, new_comp) = send(
        &app,
        "POST",
        "/marketplace/purchase/complete",
        &[buyer, cookie_new],
        Some(serde_json::to_vec(
            &json!({ "newProject": { "name": "Brand New MP Project", "planId": "scale" } }),
        )?),
        Some("application/json"),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let created_pid = Uuid::parse_str(new_comp["projectId"].as_str().ok_or("no new projectId")?)?;
    let owner_rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(created_pid)
    .bind(buyer_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(owner_rows, 1);

    // Also test empty JSON object `{}` fallback to session project + `projectName` shorthand.
    let tok_pn = store
        .record_claim(
            CloudMarketplaceKind::GoogleCloud,
            &ResolvedMarketplacePurchase::new("gcp-acct-new-proj"),
        )
        .await?;
    let cookie_pn: Header = (
        "cookie",
        Box::leak(format!("{MARKETPLACE_CLAIM_COOKIE}={tok_pn}").into_boxed_str()),
    );
    let (st, _, _) = send(
        &app,
        "POST",
        "/marketplace/purchase/complete",
        &[buyer, cookie_pn],
        Some(serde_json::to_vec(
            &json!({ "projectName": "Shorthand Project", "planId": "growth" }),
        )?),
        Some("application/json"),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Verify CompleteClaimError Display impl.
    assert!(CompleteClaimError::AlreadyClaimed
        .to_string()
        .contains("already"));
    assert_eq!(
        CompleteClaimError::BadRequest("bad".into()).to_string(),
        "bad"
    );

    // ---- 2. Azure AD OIDC RS256 Webhook + Full Lifecycle + Replay Protection ----
    let now = Utc::now();
    let az_jwt_ok = signer.sign_jwt(
        "k1",
        &json!({
            "iss": "https://login.microsoftonline.com/az-tenant-1/v2.0",
            "aud": "api://az-client-1",
            "tid": "az-tenant-1",
            "azp": AZURE_MARKETPLACE_API_RESOURCE_ID,
            "exp": (now + ChronoDuration::hours(1)).timestamp(),
        }),
    )?;
    let az_jwt_bad_tid = signer.sign_jwt(
        "k1",
        &json!({
            "iss": "https://login.microsoftonline.com/az-tenant-1/v2.0",
            "aud": "az-client-1",
            "tid": "wrong-tenant",
            "appid": AZURE_MARKETPLACE_API_RESOURCE_ID,
            "exp": (now + ChronoDuration::hours(1)).timestamp(),
        }),
    )?;
    let az_jwt_bad_caller = signer.sign_jwt(
        "k1",
        &json!({
            "iss": "https://login.microsoftonline.com/az-tenant-1/v2.0",
            "aud": "az-client-1",
            "tid": "az-tenant-1",
            "appid": "wrong-app",
            "exp": (now + ChronoDuration::hours(1)).timestamp(),
        }),
    )?;
    let az_auth_ok: Header = (
        "authorization",
        Box::leak(format!("Bearer {az_jwt_ok}").into_boxed_str()),
    );
    let az_auth_tid: Header = (
        "authorization",
        Box::leak(format!("Bearer {az_jwt_bad_tid}").into_boxed_str()),
    );
    let az_auth_caller: Header = (
        "authorization",
        Box::leak(format!("Bearer {az_jwt_bad_caller}").into_boxed_str()),
    );

    // Unsigned, bad JWT, bad tid, bad caller -> 401!
    for hdrs in [
        &[][..],
        &[("authorization", "Bearer bogus")][..],
        &[az_auth_tid][..],
        &[az_auth_caller][..],
    ] {
        assert_eq!(
            send(
                &app,
                "POST",
                "/marketplace/azure/webhook",
                hdrs,
                Some(serde_json::to_vec(
                    &json!({"id":"op-u","subscriptionId":"az-sub-new-proj","action":"Suspend"})
                )?),
                Some("application/json")
            )
            .await?
            .0,
            StatusCode::UNAUTHORIZED
        );
    }
    // ChangePlan, ChangeQuantity, Suspend, Reinstate, Unsubscribe + Replay!
    assert_eq!(
        send(&app, "POST", "/marketplace/azure/webhook", &[az_auth_ok], Some(serde_json::to_vec(&json!({"id":"az-op-plan","subscriptionId":"az-sub-new-proj","action":"ChangePlan","planId":"enterprise-plan"}))?), Some("application/json")).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, "POST", "/marketplace/azure/webhook", &[az_auth_ok], Some(serde_json::to_vec(&json!({"id":"az-op-qty","subscriptionId":"az-sub-new-proj","action":"ChangeQuantity","quantity":25}))?), Some("application/json")).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/marketplace/azure/webhook",
            &[az_auth_ok],
            Some(serde_json::to_vec(
                &json!({"id":"az-op-susp","subscriptionId":"az-sub-new-proj","action":"Suspend"})
            )?),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::OK
    );
    let (az_plan, az_qty, az_status): (Option<String>, Option<i32>, String) = sqlx::query_as(
        r#"SELECT "externalPlanId", quantity, status FROM "MarketplaceSubscription" WHERE "externalSubscriptionId" = 'az-sub-new-proj'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (az_plan.as_deref(), az_qty, az_status.as_str()),
        (Some("enterprise-plan"), Some(25), "Suspended")
    );
    let proj_st: Option<String> = sqlx::query_scalar(
        r#"SELECT "paymentProviderSubscriptionStatus" FROM "Project" WHERE _id = $1"#,
    )
    .bind(created_pid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(proj_st.as_deref(), Some("unpaid"));
    // Reinstate then Replay `az-op-susp` -> replay returns replayed=true and MUST NOT re-suspend!
    assert_eq!(
        send(
            &app,
            "POST",
            "/marketplace/azure/webhook",
            &[az_auth_ok],
            Some(serde_json::to_vec(
                &json!({"id":"az-op-rein","subscriptionId":"az-sub-new-proj","action":"Reinstate"})
            )?),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::OK
    );
    let (st, _, rep) = send(
        &app,
        "POST",
        "/marketplace/azure/webhook",
        &[az_auth_ok],
        Some(serde_json::to_vec(
            &json!({"id":"az-op-susp","subscriptionId":"az-sub-new-proj","action":"Suspend"}),
        )?),
        Some("application/json"),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rep["replayed"], json!(true));
    let still_active: String = sqlx::query_scalar(r#"SELECT status FROM "MarketplaceSubscription" WHERE "externalSubscriptionId" = 'az-sub-new-proj'"#).fetch_one(&pool).await?;
    assert_eq!(still_active, "Active");

    // ---- 3. GCP Pub/Sub OIDC RS256 Webhook + Base64 Envelope Decoding + Replay Protection ----
    let gcp_jwt_ok = signer.sign_jwt(
        "k1",
        &json!({
            "iss": "https://accounts.google.com",
            "aud": "https://oneuptime.test/api/marketplace/google-cloud/events",
            "email": "pubsub-push@oneuptime.iam.gserviceaccount.com",
            "email_verified": true,
            "exp": (now + ChronoDuration::hours(1)).timestamp(),
        }),
    )?;
    let gcp_jwt_bad = signer.sign_jwt(
        "k1",
        &json!({
            "iss": "https://accounts.google.com",
            "aud": "https://oneuptime.test/api/marketplace/google-cloud/events",
            "email": "other@attacker.iam.gserviceaccount.com",
            "email_verified": true,
            "exp": (now + ChronoDuration::hours(1)).timestamp(),
        }),
    )?;
    let gcp_auth_ok: Header = (
        "authorization",
        Box::leak(format!("Bearer {gcp_jwt_ok}").into_boxed_str()),
    );
    let gcp_auth_bad: Header = (
        "authorization",
        Box::leak(format!("Bearer {gcp_jwt_bad}").into_boxed_str()),
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/marketplace/google-cloud/events",
            &[gcp_auth_bad],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/marketplace/google-cloud/events",
            &[("authorization", "Bearer bad-jwt")],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );

    let pubsub_msg = |ev: &Value, msg_id: &str| -> Value {
        json!({
            "message": {
                "data": BASE64_STD.encode(ev.to_string().as_bytes()),
                "messageId": msg_id
            }
        })
    };
    // Invalid base64 message -> 204 No Content.
    assert_eq!(
        send(
            &app,
            "POST",
            "/marketplace/google-cloud/events",
            &[gcp_auth_ok],
            Some(serde_json::to_vec(
                &json!({"message":{"data":"!!!not-b64"}})
            )?),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    // Different providerId -> acknowledged & ignored!
    assert_eq!(
        send(&app, "POST", "/marketplace/google-cloud/events", &[gcp_auth_ok], Some(serde_json::to_vec(&pubsub_msg(&json!({"eventId":"gcp-ev-other","eventType":"ACCOUNT_DELETED","providerId":"other-provider","account":{"id":"gcp-acct-new-proj"}}), "m0"))?), Some("application/json")).await?.0,
        StatusCode::OK
    );
    // Plan change via Pub/Sub envelope -> updates externalPlanId & externalEntitlementId!
    assert_eq!(
        send(&app, "POST", "/marketplace/google-cloud/events", &[gcp_auth_ok], Some(serde_json::to_vec(&pubsub_msg(&json!({"eventType":"ENTITLEMENT_PLAN_CHANGED","providerId":"oneuptime-provider","account":{"id":"gcp-acct-new-proj"},"entitlement":{"id":"gcp-ent-1","newPendingPlan":"scale-gcp"}}), "m1"))?), Some("application/json")).await?.0,
        StatusCode::OK
    );
    // Account deletion via Pub/Sub envelope -> cancels subscription!
    assert_eq!(
        send(&app, "POST", "/marketplace/google-cloud/events", &[gcp_auth_ok], Some(serde_json::to_vec(&pubsub_msg(&json!({"eventId":"gcp-ev-del","eventType":"ACCOUNT_DELETED","providerId":"oneuptime-provider","account":{"id":"gcp-acct-new-proj"}}), "m2"))?), Some("application/json")).await?.0,
        StatusCode::OK
    );
    let gcp_st: String = sqlx::query_scalar(r#"SELECT status FROM "MarketplaceSubscription" WHERE "externalSubscriptionId" = 'gcp-acct-new-proj'"#).fetch_one(&pool).await?;
    assert_eq!(gcp_st, "Cancelled");
    // Replay `gcp-ev-del` -> 200 { received: true, replayed: true }!
    let (st, _, gcp_rep) = send(&app, "POST", "/marketplace/google-cloud/events", &[gcp_auth_ok], Some(serde_json::to_vec(&pubsub_msg(&json!({"eventId":"gcp-ev-del","eventType":"ACCOUNT_DELETED","providerId":"oneuptime-provider","account":{"id":"gcp-acct-new-proj"}}), "m2"))?), Some("application/json")).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(gcp_rep["replayed"], json!(true));

    // ---- 4. AWS Events Replay Protection ----
    let aws_ev = serde_json::to_vec(
        &json!({"eventId":"aws-ev-1","licenseArn":"aws-purchase-atomic-1","action":"subscribe-success"}),
    )?;
    assert_eq!(
        send(
            &app,
            "POST",
            "/marketplace/aws/events",
            &[(AWS_EVENTS_SECRET_HEADER, "aws-wh-sec")],
            Some(aws_ev.clone()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::OK
    );
    let (st, _, aws_rep) = send(
        &app,
        "POST",
        "/marketplace/aws/events",
        &[(AWS_EVENTS_SECRET_HEADER, "aws-wh-sec")],
        Some(aws_ev),
        Some("application/json"),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(aws_rep["replayed"], json!(true));

    // ---- 5. Vercel Webhook Lifecycle (overdue -> paid -> member.changed -> removed + invalid payload + replay) ----
    store
        .upsert_vercel_installation("icfg_1", Some("scale"))
        .await?;
    sqlx::query(
        r#"INSERT INTO "MarketplaceSubscription"
           (_id, version, marketplace, "externalSubscriptionId", "externalCustomerId", status, "projectId")
           VALUES ($1, 1, 'vercel', 'icfg_1:res_1', 'icfg_1', 'active', $2)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_vercel)
    .execute(&pool)
    .await?;

    let send_vercel = |payload: Vec<u8>| {
        let app_c = app.clone();
        async move {
            let sig = sign_vercel_webhook_payload(&payload, "vercel-client-sec")?;
            let sig_hdr: Header = ("x-vercel-signature", Box::leak(sig.into_boxed_str()));
            send(
                &app_c,
                "POST",
                "/marketplace/vercel/webhook",
                &[sig_hdr],
                Some(payload),
                Some("application/json"),
            )
            .await
        }
    };
    // Invalid payload (missing type) -> 400!
    assert_eq!(
        send_vercel(b"{}".to_vec()).await?.0,
        StatusCode::BAD_REQUEST
    );

    // Invoice overdue -> suspends Vercel subscription & marks project unpaid!
    let overdue = serde_json::to_vec(
        &json!({"id":"v-ev-1","type":"marketplace.invoice.overdue","payload":{"installationId":"icfg_1"}}),
    )?;
    assert_eq!(send_vercel(overdue.clone()).await?.0, StatusCode::OK);
    let v_st: String = sqlx::query_scalar(r#"SELECT status FROM "MarketplaceSubscription" WHERE "externalSubscriptionId" = 'icfg_1:res_1'"#).fetch_one(&pool).await?;
    assert_eq!(v_st, "Suspended");

    // Invoice paid -> reinstates Vercel subscription & marks project active!
    let paid = serde_json::to_vec(
        &json!({"id":"v-ev-2","type":"marketplace.invoice.paid","payload":{"installationId":"icfg_1"}}),
    )?;
    assert_eq!(send_vercel(paid).await?.0, StatusCode::OK);
    let v_st2: String = sqlx::query_scalar(r#"SELECT status FROM "MarketplaceSubscription" WHERE "externalSubscriptionId" = 'icfg_1:res_1'"#).fetch_one(&pool).await?;
    assert_eq!(v_st2, "Active");

    // Replay `v-ev-1` (overdue) -> replayed=true, MUST NOT re-suspend!
    let (st, _, v_rep) = send_vercel(overdue).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_rep["replayed"], json!(true));
    let v_st_after_rep: String = sqlx::query_scalar(r#"SELECT status FROM "MarketplaceSubscription" WHERE "externalSubscriptionId" = 'icfg_1:res_1'"#).fetch_one(&pool).await?;
    assert_eq!(v_st_after_rep, "Active");

    // Member changed (role NONE) -> removes leaver@vercel.test from project_vercel (+ unknown email no-op)!
    let mem_ev = serde_json::to_vec(
        &json!({"id":"v-ev-3","type":"marketplace.member.changed","payload":{"installationId":"icfg_1","role":"NONE","userEmail":"leaver@vercel.test"}}),
    )?;
    assert_eq!(send_vercel(mem_ev).await?.0, StatusCode::OK);
    let mem_left: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#)
        .bind(project_vercel)
        .bind(vercel_member_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(mem_left, 0);
    let mem_unknown = serde_json::to_vec(
        &json!({"id":"v-ev-4","type":"marketplace.member.changed","payload":{"installationId":"icfg_1","role":"NONE","userEmail":"nobody@vercel.test"}}),
    )?;
    assert_eq!(send_vercel(mem_unknown).await?.0, StatusCode::OK);
    // role NONE without email and non-NONE role (ADMIN) are both accepted no-ops.
    let mem_no_email = serde_json::to_vec(
        &json!({"id":"v-ev-4b","type":"marketplace.member.changed","payload":{"installationId":"icfg_1","role":"NONE"}}),
    )?;
    assert_eq!(send_vercel(mem_no_email).await?.0, StatusCode::OK);
    let mem_admin = serde_json::to_vec(
        &json!({"id":"v-ev-4c","type":"marketplace.member.changed","payload":{"installationId":"icfg_1","role":"ADMIN","userEmail":"admin@vercel.test"}}),
    )?;
    assert_eq!(send_vercel(mem_admin).await?.0, StatusCode::OK);
    // Unlinked Vercel subscription row (projectId NULL) alongside linked row during status transition.
    sqlx::query(
        r#"INSERT INTO "MarketplaceSubscription"
           (_id, version, marketplace, "externalSubscriptionId", status, "projectId")
           VALUES ($1, 1, 'vercel', 'icfg_1:res_unlinked', 'active', NULL)"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    // Integration uninstalled (`payload.configuration.id`) -> soft-deletes installation & cancels subscriptions!
    let removed = serde_json::to_vec(
        &json!({"id":"v-ev-5","type":"integration-configuration.removed","payload":{"configuration":{"id":"icfg_1"}}}),
    )?;
    assert_eq!(send_vercel(removed).await?.0, StatusCode::OK);
    assert!(store.get_vercel_installation("icfg_1").await?.is_none());
    let v_cancelled: String = sqlx::query_scalar(r#"SELECT status FROM "MarketplaceSubscription" WHERE "externalSubscriptionId" = 'icfg_1:res_1'"#).fetch_one(&pool).await?;
    assert_eq!(v_cancelled, "Cancelled");

    // Azure webhook default JWKS URL path (malformed JWT rejected before any network call).
    let az_default_state = Arc::new(PgCloudMarketplaceState::from_env(
        store.clone(),
        &EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("AZURE_MARKETPLACE_TENANT_ID", "az-default-tenant"),
            ("AZURE_MARKETPLACE_CLIENT_ID", "az-default-client"),
        ]),
    ));
    let az_default_app = build_pg_cloud_marketplace_api_router(az_default_state, ids.auth());
    assert_eq!(
        send(
            &az_default_app,
            "POST",
            "/marketplace/azure/webhook",
            &[("authorization", "Bearer not-a-jwt")],
            Some(serde_json::to_vec(
                &json!({"action":"Suspend","subscriptionId":"s"})
            )?),
            Some("application/json"),
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );

    // Claim completion with an empty JSON object `{}` names no project and links none; a DB
    // storage error -> 500.
    let mut state_empty_obj = PgCloudMarketplaceState::from_env(store.clone(), &env);
    state_empty_obj.purchase_resolver =
        Arc::new(StaticResolver("aws-purchase-empty-obj".to_string()));
    let app_empty_obj =
        build_pg_cloud_marketplace_api_router(Arc::new(state_empty_obj), ids.auth());
    let (_, hdrs_eo, _) = send(
        &app_empty_obj,
        "POST",
        "/marketplace/aws/register",
        &[],
        Some(b"x-amzn-marketplace-token=tok-eo".to_vec()),
        Some("application/x-www-form-urlencoded"),
    )
    .await?;
    let tok_eo = extract_cookie_token(&hdrs_eo).ok_or("missing eo cookie")?;
    let cookie_eo: Header = (
        "cookie",
        Box::leak(format!("{MARKETPLACE_CLAIM_COOKIE}={tok_eo}").into_boxed_str()),
    );
    assert_eq!(
        send(
            &app_empty_obj,
            "POST",
            "/marketplace/purchase/complete",
            &[buyer, cookie_eo],
            Some(b"{}".to_vec()),
            Some("application/json"),
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    let mut state_err = PgCloudMarketplaceState::from_env(store.clone(), &env);
    state_err.purchase_resolver = Arc::new(StaticResolver("aws-purchase-dberr".to_string()));
    let app_err = build_pg_cloud_marketplace_api_router(Arc::new(state_err), ids.auth());
    let (_, hdrs_err, _) = send(
        &app_err,
        "POST",
        "/marketplace/aws/register",
        &[],
        Some(b"x-amzn-marketplace-token=tok-err".to_vec()),
        Some("application/x-www-form-urlencoded"),
    )
    .await?;
    let tok_err = extract_cookie_token(&hdrs_err).ok_or("missing err cookie")?;
    let cookie_err: Header = (
        "cookie",
        Box::leak(format!("{MARKETPLACE_CLAIM_COOKIE}={tok_err}").into_boxed_str()),
    );
    sqlx::query(r#"DROP TABLE "Project" CASCADE"#)
        .execute(&pool)
        .await?;
    assert_eq!(
        send(
            &app_err,
            "POST",
            "/marketplace/purchase/complete",
            &[buyer, cookie_err],
            Some(serde_json::to_vec(
                &json!({"projectId": project_a.to_string()})
            )?),
            Some("application/json"),
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    // ---- 6. In-Memory CloudMarketplaceState Second-Claim Refusal (409 Conflict) ----
    let mem_state = Arc::new(CloudMarketplaceState {
        is_billing_enabled: true,
        public_origin: "https://oneuptime.test".to_string(),
        microsoft_sign_in_configured: false,
        aws_events_secret: "s".to_string(),
        azure_webhook_bearer: "b".to_string(),
        gcp_events_bearer: "g".to_string(),
        vercel_configured: false,
        vercel_oidc_token: "v".to_string(),
        vercel_webhook_secret: "vs".to_string(),
        require_two_factor_for_master_admins: true,
        purchase_resolver: Arc::new(StaticResolver("mem-purchase-1".to_string())),
        claims: RwLock::new(HashMap::new()),
        project_usage: RwLock::new(HashMap::new()),
        vercel_installations: RwLock::new(HashMap::new()),
        vercel_idempotency: RwLock::new(HashMap::new()),
    });
    let mem_app = build_cloud_marketplace_api_router(mem_state, ids.auth());
    let (st, mhdrs, _) = send(
        &mem_app,
        "POST",
        "/marketplace/aws/register",
        &[],
        Some(b"x-amzn-marketplace-token=t".to_vec()),
        Some("application/x-www-form-urlencoded"),
    )
    .await?;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let mtok = extract_cookie_token(&mhdrs).ok_or("no mem cookie")?;
    let mcookie: Header = (
        "cookie",
        Box::leak(format!("{MARKETPLACE_CLAIM_COOKIE}={mtok}").into_boxed_str()),
    );
    assert_eq!(
        send(
            &mem_app,
            "POST",
            "/marketplace/purchase/complete",
            &[buyer, mcookie],
            None,
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &mem_app,
            "POST",
            "/marketplace/purchase/complete",
            &[buyer, mcookie],
            None,
            None
        )
        .await?
        .0,
        StatusCode::CONFLICT
    );

    Ok(())
}

#[tokio::test]
async fn pg_marketplace_adapters_lifecycle_azure_confirm_and_vercel_oidc() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = PgMarketplaceStore::new(pool.clone());
    let now = Utc::now();

    // 1. Seed users & projects (one eligible, one already marketplace-linked).
    let ids = Identities::new();
    let buyer_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug, "isMasterAdmin")
           VALUES ($1, 1, 'buyer-cov@example.com', 'buyer-cov', false)"#,
    )
    .bind(buyer_id)
    .execute(&pool)
    .await?;
    let buyer_hdr = ids.session_of(&buyer_id.to_string(), false)?;
    let proj_eligible = Uuid::new_v4();
    let proj_linked = Uuid::new_v4();
    // The buyer owns both: only how the linked one is billed keeps it from the purchase.
    for pid in [proj_eligible, proj_linked] {
        let project = ids.known_project(&pid.to_string());
        ids.grant(&buyer_id.to_string(), project, &["ProjectOwner"])?;
    }
    for (pid, name, slug, mp) in [
        (proj_eligible, "Eligible Project", "eligible-proj", None),
        (proj_linked, "Linked Project", "linked-proj", Some("AWS")),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "billingMarketplace")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(pid)
        .bind(name)
        .bind(slug)
        .bind(mp)
        .execute(&pool)
        .await?;
        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" (_id, version, "projectId", name, slug, "isPermissionsEditable", "isTeamDeleteable", "shouldHaveAtLeastOneMember", "isTeamEditable")
               VALUES ($1, 1, $2, 'Owners', $3, true, true, true, true)"#,
        )
        .bind(team_id)
        .bind(pid)
        .bind(format!("owners-{slug}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(team_id)
        .bind(buyer_id)
        .execute(&pool)
        .await?;
    }

    // 2. Cover update_subscription_status, unlink_project_subscription, and
    //    update_project_plan_on_marketplace.
    let sub_aws_linked = Uuid::new_v4();
    let sub_vercel = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MarketplaceSubscription"
           (_id, version, marketplace, "externalSubscriptionId", status, "projectId",
            "isUsageMetered", "unreportedUsageInUSD", "usageReportedUntil")
           VALUES
           ($1, 1, 'AWS', 'aws-sync-linked', 'Active', $3, true, 12.0, NULL),
           ($2, 1, 'Vercel', 'v-sub-status', 'Active', NULL, false, 0, NULL)"#,
    )
    .bind(sub_aws_linked)
    .bind(sub_vercel)
    .bind(proj_linked)
    .execute(&pool)
    .await?;

    let updated = store
        .update_subscription_status(
            CloudMarketplaceKind::Vercel,
            "v-sub-status",
            "Suspended",
            Some("invoice-overdue"),
        )
        .await?;
    assert_eq!(updated, 1);

    let plan_rows = store
        .update_project_plan_on_marketplace(proj_linked, "enterprise")
        .await?;
    assert!(plan_rows >= 1);
    let unlinked = store.unlink_project_subscription(proj_linked).await?;
    assert!(unlinked >= 1);

    // 3. Cover Vercel store edge cases: empty resource name -> "Vercel Project",
    //    get_vercel_installation with stored resource, and missing resource on patch/rotate.
    store
        .upsert_vercel_installation("icfg_cov", Some("plan-1"))
        .await?;
    let _created_res = store
        .create_vercel_resource(
            "icfg_cov",
            None,
            "prod-1".to_string(),
            "   ".to_string(),
            "plan-1".to_string(),
        )
        .await?
        .ok_or("missing created vercel resource")?;
    let vercel_proj_exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM "Project" WHERE name = 'Vercel Project')"#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(vercel_proj_exists);
    // Insert a Vercel row whose `details` lacks a `resource` object to cover list/patch/rotate None branches.
    sqlx::query(
        r#"INSERT INTO "MarketplaceSubscription"
           (_id, version, marketplace, "externalCustomerId", "externalSubscriptionId", status, details)
           VALUES ($1, 1, 'Vercel', 'icfg_cov', 'icfg_cov:no-details', 'Active', NULL)"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    // NULL tokenType defaults billing_plan_id to "free" (1084).
    sqlx::query(
        r#"UPDATE "VercelMarketplaceInstallation" SET "tokenType" = NULL WHERE "installationId" = 'icfg_cov'"#,
    )
    .execute(&pool)
    .await?;
    let loaded = store
        .get_vercel_installation("icfg_cov")
        .await?
        .ok_or("missing vercel installation")?;
    assert_eq!(loaded.billing_plan_id, "free");
    assert!(!loaded.resources.is_empty());
    assert!(store
        .patch_vercel_resource("icfg_cov", "no-details", Some("x".to_string()), None)
        .await?
        .is_none());
    assert!(store
        .rotate_vercel_resource_secret("icfg_cov", "no-details")
        .await?
        .is_none());

    // 4. Cover SelfHostedUsageStore::load error when GlobalConfig holds unreadable JSON.
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "enterpriseMarketplaceBilling" = '"corrupted-non-object"'::jsonb
           WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    assert!(SelfHostedUsageStore::load(&store).await.is_err());

    // 5. Mock Axum server for Azure OIDC JWKS, Azure OAuth token, Azure SaaS Fulfillment PATCH,
    //    and Vercel OIDC JWKS.
    let rsa = EphemeralRsaSigner::generate()?;
    let jwks = rsa.jwks_json("k-cov");
    let jwks_for_az = jwks.clone();
    let jwks_for_vc = jwks;
    let mock_srv = Router::new()
        .route(
            "/jwks",
            get(move || {
                let body = jwks_for_az.clone();
                async move { (StatusCode::OK, Json(body)) }
            }),
        )
        .route(
            "/vercel-jwks",
            get(move || {
                let body = jwks_for_vc.clone();
                async move { (StatusCode::OK, Json(body)) }
            }),
        )
        .route(
            "/oauth/token",
            post(|| async { (StatusCode::OK, Json(json!({ "access_token": "az-tok" }))) }),
        )
        .route(
            "/saas/subscriptions/az-sub-confirm/operations/op-ok",
            patch(|| async { StatusCode::OK }),
        )
        .route(
            "/saas/subscriptions/az-sub-confirm/operations/op-fail",
            patch(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        );
    let mock_base = spawn_router(mock_srv).await?;

    let env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("HOST", "oneuptime.test"),
        ("HTTP_PROTOCOL", "https"),
        ("AZURE_MARKETPLACE_TENANT_ID", "tenant-cov"),
        ("AZURE_MARKETPLACE_CLIENT_ID", "client-cov"),
        ("AZURE_MARKETPLACE_CLIENT_SECRET", "secret-cov"),
        ("VERCEL_MARKETPLACE_CLIENT_ID", "vc-client-cov"),
    ]);
    let mut state = PgCloudMarketplaceState::from_env(store.clone(), &env);
    state.azure_jwks_url = Some(format!("{mock_base}/jwks"));
    state.azure_token_url = Some(format!("{mock_base}/oauth/token"));
    state.azure_api_base_url = mock_base.clone();
    state.vercel_jwks_url = format!("{mock_base}/vercel-jwks");
    state.purchase_resolver = Arc::new(StaticResolver("aws-details-cov".to_string()));
    let app = build_pg_cloud_marketplace_api_router(Arc::new(state), ids.auth());

    // 6. Azure webhook operation confirmation: both 200 OK (ChangePlan) and 500 error (ChangeQuantity).
    let exp = (now + ChronoDuration::minutes(10)).timestamp();
    let az_jwt = rsa.sign_jwt(
        "k-cov",
        &json!({
            "iss": "https://login.microsoftonline.com/tenant-cov/v2.0",
            "aud": "client-cov",
            "tid": "tenant-cov",
            "appid": AZURE_MARKETPLACE_API_RESOURCE_ID,
            "exp": exp,
        }),
    )?;
    let az_auth_val = format!("Bearer {az_jwt}");
    let az_auth = ("authorization", az_auth_val.as_str());
    let (st, _, body) = send(
        &app,
        "POST",
        "/marketplace/azure/webhook",
        &[az_auth],
        Some(serde_json::to_vec(&json!({
            "id": "op-ok",
            "subscriptionId": "az-sub-confirm",
            "action": "ChangePlan",
            "planId": "enterprise"
        }))?),
        Some("application/json"),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["received"], json!(true));

    let (st, _, _) = send(
        &app,
        "POST",
        "/marketplace/azure/webhook",
        &[az_auth],
        Some(serde_json::to_vec(&json!({
            "id": "op-fail",
            "subscriptionId": "az-sub-confirm",
            "action": "ChangeQuantity",
            "quantity": 5
        }))?),
        Some("application/json"),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // 7. POST /marketplace/purchase/details returning both an eligible project and an already-marketplace project.
    let (st, hdrs, _) = send(
        &app,
        "POST",
        "/marketplace/aws/register",
        &[],
        Some(b"x-amzn-marketplace-token=tok-details".to_vec()),
        Some("application/x-www-form-urlencoded"),
    )
    .await?;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let claim_tok = extract_cookie_token(&hdrs).ok_or("no claim cookie")?;
    let cookie_val = format!("{MARKETPLACE_CLAIM_COOKIE}={claim_tok}");
    let cookie_hdr = ("cookie", cookie_val.as_str());
    let (st, _, details) = send(
        &app,
        "POST",
        "/marketplace/purchase/details",
        &[buyer_hdr, cookie_hdr],
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let projs = details["projects"].as_array().ok_or("projects array")?;
    assert_eq!(projs.len(), 2);
    assert!(projs.iter().any(|p| p["isEligible"] == json!(true)));
    assert!(projs.iter().any(|p| p["isEligible"] == json!(false)
        && p["refusal"] == json!("already_billed_by_marketplace")));

    // 8. Vercel OIDC RS256 bearer auth: valid access_token -> 200, wrong type -> 403, invalid sig -> 403.
    let vc_good = rsa.sign_jwt(
        "k-cov",
        &json!({
            "iss": VERCEL_MARKETPLACE_ISSUER,
            "aud": "vc-client-cov",
            "type": "access_token",
            "exp": exp,
        }),
    )?;
    let vc_good_hdr = format!("Bearer {vc_good}");
    let (st, _, _) = send(
        &app,
        "GET",
        "/marketplace/vercel/v1/installations/icfg_cov",
        &[("authorization", vc_good_hdr.as_str())],
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let vc_wrong_type = rsa.sign_jwt(
        "k-cov",
        &json!({
            "iss": VERCEL_MARKETPLACE_ISSUER,
            "aud": "vc-client-cov",
            "type": "refresh_token",
            "exp": exp,
        }),
    )?;
    let vc_wrong_hdr = format!("Bearer {vc_wrong_type}");
    assert_eq!(
        send(
            &app,
            "GET",
            "/marketplace/vercel/v1/installations/icfg_cov",
            &[("authorization", vc_wrong_hdr.as_str())],
            None,
            None,
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &app,
            "GET",
            "/marketplace/vercel/v1/installations/icfg_cov",
            &[("authorization", "Bearer aaa.bbb.ccc")],
            None,
            None,
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );

    // The Node.js server's names for the push token's service account and
    // audience are read too, and an audience left unset is the push
    // endpoint's own URL, as Node's was (#14400).
    let node_names = PgCloudMarketplaceState::from_env(
        store.clone(),
        &EnvSource::from_pairs([
            (
                "GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL",
                "pubsub-push@oneuptime.iam.gserviceaccount.com",
            ),
            (
                "GOOGLE_CLOUD_MARKETPLACE_PUBSUB_AUDIENCE",
                "https://push.example.com/events",
            ),
        ]),
    );
    assert_eq!(
        (
            node_names.gcp_push_service_account.as_deref(),
            node_names.gcp_push_audience.as_deref(),
        ),
        (
            Some("pubsub-push@oneuptime.iam.gserviceaccount.com"),
            Some("https://push.example.com/events"),
        )
    );
    let unset_audience = PgCloudMarketplaceState::from_env(
        store.clone(),
        &EnvSource::from_pairs([
            ("HOST", "oneuptime.test"),
            ("HTTP_PROTOCOL", "https"),
            (
                "GOOGLE_CLOUD_MARKETPLACE_PUSH_SERVICE_ACCOUNT",
                "pubsub-push@oneuptime.iam.gserviceaccount.com",
            ),
        ]),
    );
    assert_eq!(
        unset_audience.gcp_push_audience.as_deref(),
        Some("https://oneuptime.test/api/marketplace/google-cloud/events")
    );
    let neither = PgCloudMarketplaceState::from_env(store.clone(), &EnvSource::new());
    assert_eq!(
        (neither.gcp_push_service_account, neither.gcp_push_audience),
        (None, None)
    );

    // 3-segment bearer token when vercel_client_id is None falls through to static token check (2419).
    let env_static = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("VERCEL_MARKETPLACE_OIDC_TOKEN", "static-only-tok"),
    ]);
    let static_app = build_pg_cloud_marketplace_api_router(
        Arc::new(PgCloudMarketplaceState::from_env(store, &env_static)),
        ids.auth(),
    );
    assert_eq!(
        send(
            &static_app,
            "GET",
            "/marketplace/vercel/v1/installations/icfg_cov",
            &[("authorization", "Bearer aaa.bbb.ccc")],
            None,
            None,
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );

    Ok(())
}

/// A project of the claim test: its name, the marketplace that bills it, whether the reseller
/// sold it, whether it is blocked, and the buyer's permissions there (`None`: no member).
type ClaimProject<'a> = (&'a str, Option<&'a str>, bool, bool, Option<&'a [&'a str]>);

/// A purchase is linked only to a project the buyer may move over, as Node's
/// `MarketplacePurchaseClaim` decided: one of theirs, not blocked, not billed by a
/// marketplace or a reseller already, and chosen by its owner or somebody who manages its
/// billing. The purchase page lists the same refusals, and a request that names no
/// project links none.
#[tokio::test]
async fn a_purchase_is_linked_only_to_a_project_its_buyer_may_move_over() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = PgMarketplaceStore::new(pool.clone());
    let ids = Identities::new();
    let buyer_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, 'claims@buyer.test', 'claims-buyer')"#)
        .bind(buyer_id)
        .execute(&pool)
        .await?;
    let buyer = ids.session_of(&buyer_id.to_string(), false)?;
    let reseller_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Reseller" (_id, version, "resellerId", name, description, username, password) VALUES ($1, 1, 'claims-r', 'R', 'Reseller', 'u', 'p')"#)
        .bind(reseller_id)
        .execute(&pool)
        .await?;

    let projects: [ClaimProject<'_>; 7] = [
        ("A Owned", None, false, false, Some(&["ProjectOwner"])),
        (
            "B Billing",
            None,
            false,
            false,
            Some(&["ManageProjectBilling"]),
        ),
        ("C Member", None, false, false, Some(&["ProjectAdmin"])),
        ("D Resold", None, true, false, Some(&["ProjectOwner"])),
        (
            "E Elsewhere",
            Some("Azure"),
            false,
            false,
            Some(&["ProjectOwner"]),
        ),
        ("F Blocked", None, false, true, Some(&["ProjectOwner"])),
        ("G Stranger", None, false, false, None),
    ];
    let mut ids_of = HashMap::new();
    for (name, billed_by, is_resold, is_blocked, held) in projects {
        let pid = Uuid::new_v4();
        ids_of.insert(name, pid);
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "billingMarketplace", "resellerId", "isBlocked", "paymentProviderSubscriptionStatus")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'canceled')"#,
        )
        .bind(pid)
        .bind(name)
        .bind(format!("claims-{}", pid.simple()))
        .bind(billed_by)
        .bind(is_resold.then_some(reseller_id))
        .bind(is_blocked)
        .execute(&pool)
        .await?;
        let Some(held) = held else {
            continue;
        };
        let team_id = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Team', $3)"#)
            .bind(team_id)
            .bind(pid)
            .bind(format!("claims-team-{}", team_id.simple()))
            .execute(&pool)
            .await?;
        sqlx::query(r#"INSERT INTO "TeamMember" (_id, version, "teamId", "projectId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
            .bind(Uuid::new_v4())
            .bind(team_id)
            .bind(pid)
            .bind(buyer_id)
            .execute(&pool)
            .await?;
        let project = ids.known_project(&pid.to_string());
        ids.grant(&buyer_id.to_string(), project, held)?;
    }
    let pid = |name: &str| ids_of.get(name).copied().ok_or("project");

    let env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("HOST", "oneuptime.test"),
        ("HTTP_PROTOCOL", "https"),
    ]);
    let state = Arc::new(PgCloudMarketplaceState::from_env(store.clone(), &env));
    let app = build_pg_cloud_marketplace_api_router(state, ids.auth());
    let token = store
        .record_claim(
            CloudMarketplaceKind::Aws,
            &ResolvedMarketplacePurchase::new("aws-claims-purchase"),
        )
        .await?;
    let cookie = format!("{MARKETPLACE_CLAIM_COOKIE}={token}");
    let cookie: Header = ("cookie", Box::leak(cookie.into_boxed_str()));

    // The purchase page lists the buyer's projects that are not blocked, each with why it
    // cannot take the purchase, in the values the page reads.
    let (status, _, details) = send(
        &app,
        "POST",
        "/marketplace/purchase/details",
        &[buyer, cookie],
        None,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let listed: Vec<(String, Value, Value)> = details["projects"]
        .as_array()
        .ok_or("projects")?
        .iter()
        .map(|p| {
            let name = p["name"].as_str().unwrap_or_default().to_string();
            (name, p["isEligible"].clone(), p["refusal"].clone())
        })
        .collect();
    assert_eq!(
        listed,
        vec![
            ("A Owned".to_string(), json!(true), Value::Null),
            ("B Billing".to_string(), json!(true), Value::Null),
            (
                "C Member".to_string(),
                json!(false),
                json!("not_billing_manager")
            ),
            (
                "D Resold".to_string(),
                json!(false),
                json!("bought_from_reseller")
            ),
            (
                "E Elsewhere".to_string(),
                json!(false),
                json!("already_billed_by_marketplace")
            ),
        ]
    );

    let complete = |body: Option<Value>, extra: Option<Header>| {
        let app = app.clone();
        async move {
            let mut headers = vec![buyer, cookie];
            headers.extend(extra);
            let body = body.map(|b| b.to_string().into_bytes());
            send(
                &app,
                "POST",
                "/marketplace/purchase/complete",
                &headers,
                body,
                Some("application/json"),
            )
            .await
        }
    };
    let not_a_member = "You are not a member of this project.";
    let refusals = [
        ("C Member", "Only the Project Owners, or people who manage its billing, can change how it is billed."),
        ("D Resold", "This project was bought from a OneUptime reseller, which bills it."),
        ("E Elsewhere", "This project is already billed through a cloud marketplace purchase."),
        ("F Blocked", not_a_member),
        ("G Stranger", not_a_member),
    ];
    for (name, words) in refusals {
        let (status, _, body) =
            complete(Some(json!({ "projectId": pid(name)?.to_string() })), None).await?;
        assert_eq!(
            (status, body),
            (StatusCode::BAD_REQUEST, json!({ "error": words })),
            "{name}"
        );
    }
    // A request that names neither a project nor a new one links none, not even the project it
    // is sent for.
    let owned = Box::leak(pid("A Owned")?.to_string().into_boxed_str());
    for body in [None, Some(json!({}))] {
        let (status, _, answer) = complete(body, Some(("tenantid", owned))).await?;
        assert_eq!(
            (status, answer),
            (
                StatusCode::BAD_REQUEST,
                json!({ "error": "Choose a project for this purchase, or name a new one." })
            )
        );
    }
    let billed: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT name, "billingMarketplace", "paymentProviderSubscriptionStatus" FROM "Project" ORDER BY name"#,
    )
    .fetch_all(&pool)
    .await?;
    assert!(
        billed.iter().all(|(name, by, status)| {
            by.as_deref() == (name == "E Elsewhere").then_some("Azure")
                && status.as_deref() == Some("canceled")
        }),
        "{billed:?}"
    );
    let linked: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "projectId" FROM "MarketplaceSubscription" WHERE "externalSubscriptionId" = 'aws-claims-purchase' AND "linkedAt" IS NULL"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(linked, None);

    // Somebody who manages the project's billing links it.
    let billing = pid("B Billing")?;
    let (status, _, body) =
        complete(Some(json!({ "projectId": billing.to_string() })), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["projectId"], json!(billing.to_string()));
    let now_billed: (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "billingMarketplace", "paymentProviderSubscriptionStatus" FROM "Project" WHERE _id = $1"#,
    )
    .bind(billing)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        now_billed,
        (Some("AWS".to_string()), Some("active".to_string()))
    );
    Ok(())
}
