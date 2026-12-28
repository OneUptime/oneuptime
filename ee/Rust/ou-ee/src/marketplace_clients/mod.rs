//! Production Cloud Marketplace HTTP purchase resolvers (AWS `ResolveCustomer`
//! with SigV4, Azure SaaS Fulfillment `resolve`, Google Cloud Procurement JWT +
//! account verification), RS256 OIDC JWKS verifier (Azure AD & GCP Pub/Sub), and
//! Pub/Sub / Vercel webhook event parsers (`#13902`).

use crate::cloud_marketplace_adapters::{
    azure_subscription_facts, azure_subscription_status, MarketplacePurchaseFacts,
};
use crate::cloud_marketplace_apis::{AzureSaasApi, AzureSaasSubscription};
use crate::marketplace::{
    is_arm_resource_id, CloudMarketplaceKind, MarketplacePurchaseResolver, MarketplaceTokenRefusal,
    ResolvedMarketplacePurchase, SelfHostedMarketplaceConfig, SELF_HOSTED_USAGE_DIMENSION,
};
use crate::marketplace_api::{
    is_retryable_status, is_success, iso_millis, marketplace_http_client, number_of,
    parse_json_object, read_aws_error_type, send_aws_json_request, send_marketplace_request,
    summarize, AwsSigningKey, GoogleCloudEndpoints, GoogleCloudMarketplaceApi,
    GoogleCloudServiceControlError, GoogleCloudUsageOperation, GoogleServiceAccountKey,
    MarketplaceApiError, MarketplaceHttpResponse, MARKETPLACE_HTTP_TIMEOUT,
};
use crate::self_hosted_billing::{
    SelfHostedUsageOutcome, SelfHostedUsageReport, SelfHostedUsageTransport,
};
use async_trait::async_trait;
use aws_lc_rs::signature::{RsaPublicKeyComponents, RSA_PKCS1_2048_8192_SHA256};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_http_kit::{sign_aws_request, AwsSignInput};
use ou_notifications::aws_sts::aws_sts_host;
use parking_lot::{Mutex, RwLock};
use reqwest::Client;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

mod purchase_resolver;
mod self_hosted_transport;

pub use purchase_resolver::{resolved_azure_subscription, HttpMarketplacePurchaseResolver};
pub use self_hosted_transport::{
    aws_metering_host, read_batch_result, AzureUsageEventResult, HttpSelfHostedUsageTransport,
    AWS_NOT_ENTITLED_ERROR_CODES, AWS_SETUP_ERROR_CODES, AZURE_MARKETPLACE_METERING_RESOURCE,
    AZURE_NOT_ENTITLED_STATUSES, AZURE_SETUP_STATUSES, GOOGLE_CLOUD_NOT_ENTITLED_CODES,
};

/// Microsoft Marketplace SaaS Fulfillment API resource / caller app ID.
pub const AZURE_MARKETPLACE_API_RESOURCE_ID: &str = "20e940b3-4c77-4b0b-9a53-9e16a1b010a7";

/// Default AWS Marketplace Metering endpoint (`us-east-1`).
pub const AWS_METERING_ENDPOINT: &str = "https://metering.marketplace.us-east-1.amazonaws.com";

/// Default Azure SaaS Fulfillment API base URL.
pub const AZURE_SAAS_API_BASE_URL: &str = "https://marketplaceapi.microsoft.com/api";

/// Default Google Cloud Marketplace signup token issuer.
pub const GOOGLE_CLOUD_SIGNUP_TOKEN_ISSUER: &str =
    "https://www.googleapis.com/robot/v1/metadata/x509/cloud-commerce-partner@system.gserviceaccount.com";

/// Default Google Cloud Marketplace signup JWKS URL (built in, matching Node).
pub const GOOGLE_CLOUD_SIGNUP_JWKS_URL: &str =
    "https://www.googleapis.com/robot/v1/metadata/jwk/cloud-commerce-partner@system.gserviceaccount.com";

/// Default Google OIDC JWKS URL for Pub/Sub push tokens.
pub const GOOGLE_OIDC_JWKS_URL: &str = "https://www.googleapis.com/oauth2/v3/certs";

/// Default Vercel Marketplace OIDC issuer (`VercelMarketplaceAuth.ts`).
pub const VERCEL_MARKETPLACE_ISSUER: &str = "https://marketplace.vercel.com";

/// Default Vercel Marketplace OIDC JWKS URL (`VercelMarketplaceAuth.ts`).
pub const VERCEL_MARKETPLACE_JWKS_URL: &str = "https://marketplace.vercel.com/.well-known/jwks";

/// Valid Google OIDC token issuers.
pub const GOOGLE_OIDC_ISSUERS: &[&str] = &["https://accounts.google.com", "accounts.google.com"];

const AWS_SIGNING_REGION: &str = "us-east-1";
const AWS_SIGNING_SERVICE: &str = "aws-marketplace";
const JWKS_CACHE_TTL_SECS: i64 = 3600;
const HTTP_TIMEOUT_SECS: u64 = 15;

// ============================================================================
// RS256 OIDC JWT + JWKS Verifier (Azure AD, GCP Pub/Sub, GCP Signup)
// ============================================================================

/// Error returned when verifying an RS256 OIDC JWT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OidcVerifyError {
    /// The token's `exp` claim is in the past (used to return `NotLive` on signup).
    Expired,
    /// Malformed token, bad algorithm, bad signature, unknown `kid`, or mismatched claims.
    Invalid(&'static str),
    /// Could not fetch or parse the JWKS endpoint.
    FetchFailed,
}

#[derive(Debug, Clone)]
struct RsaJwk {
    n: Vec<u8>,
    e: Vec<u8>,
}

#[derive(Debug, Clone)]
struct CachedJwks {
    keys: HashMap<String, RsaJwk>,
    expires_at: DateTime<Utc>,
}

/// Caching RS256 OIDC JWT verifier backed by JWKS endpoints (`aws-lc-rs`).
pub struct OidcJwtVerifier {
    client: Client,
    cache: RwLock<HashMap<String, CachedJwks>>,
}

impl fmt::Debug for OidcJwtVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcJwtVerifier").finish_non_exhaustive()
    }
}

impl Default for OidcJwtVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl OidcJwtVerifier {
    /// Creates a new JWKS-backed RS256 verifier using [`marketplace_http_client`] so process
    /// CA roots are trusted and redirects are refused.
    pub fn new() -> Self {
        let client = marketplace_http_client(Duration::from_secs(HTTP_TIMEOUT_SECS));
        Self {
            client,
            cache: RwLock::new(HashMap::new()),
        }
    }

    async fn fetch_jwks(
        &self,
        url: &str,
        now: DateTime<Utc>,
    ) -> Result<HashMap<String, RsaJwk>, OidcVerifyError> {
        let resp = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|_| OidcVerifyError::FetchFailed)?;
        if !resp.status().is_success() {
            return Err(OidcVerifyError::FetchFailed);
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|_| OidcVerifyError::FetchFailed)?;
        let Some(entries) = body.get("keys").and_then(Value::as_array) else {
            return Err(OidcVerifyError::FetchFailed);
        };
        let mut keys = HashMap::new();
        for entry in entries {
            if entry.get("kty").and_then(Value::as_str) != Some("RSA") {
                continue;
            }
            let (Some(kid), Some(n_b64), Some(e_b64)) = (
                entry.get("kid").and_then(Value::as_str),
                entry.get("n").and_then(Value::as_str),
                entry.get("e").and_then(Value::as_str),
            ) else {
                continue;
            };
            if let (Ok(n), Ok(e)) = (URL_SAFE_NO_PAD.decode(n_b64), URL_SAFE_NO_PAD.decode(e_b64)) {
                keys.insert(kid.to_string(), RsaJwk { n, e });
            }
        }
        self.cache.write().insert(
            url.to_string(),
            CachedJwks {
                keys: keys.clone(),
                expires_at: now + ChronoDuration::seconds(JWKS_CACHE_TTL_SECS),
            },
        );
        Ok(keys)
    }

    async fn get_key(
        &self,
        url: &str,
        kid: &str,
        now: DateTime<Utc>,
    ) -> Result<RsaJwk, OidcVerifyError> {
        if let Some(cached) = self.cache.read().get(url).filter(|c| c.expires_at > now) {
            if let Some(k) = cached.keys.get(kid) {
                return Ok(k.clone());
            }
        }
        let refreshed = self.fetch_jwks(url, now).await?;
        refreshed
            .get(kid)
            .cloned()
            .ok_or(OidcVerifyError::Invalid("unknown kid"))
    }

    /// Verifies an RS256 compact JWT against `jwks_url`, validating signature, `iss`, `aud`,
    /// `nbf`, and `exp` at `now`.
    pub async fn verify_rs256(
        &self,
        token: &str,
        jwks_url: &str,
        expected_issuers: &[String],
        expected_audiences: &[String],
        now: DateTime<Utc>,
    ) -> Result<Map<String, Value>, OidcVerifyError> {
        let mut parts = token.split('.');
        let (Some(hdr_b64), Some(pay_b64), Some(sig_b64), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(OidcVerifyError::Invalid("malformed jwt"));
        };
        let hdr_bytes = URL_SAFE_NO_PAD
            .decode(hdr_b64)
            .map_err(|_| OidcVerifyError::Invalid("invalid header base64"))?;
        let hdr: Value = serde_json::from_slice(&hdr_bytes)
            .map_err(|_| OidcVerifyError::Invalid("invalid header json"))?;
        if hdr.get("alg").and_then(Value::as_str) != Some("RS256") {
            return Err(OidcVerifyError::Invalid("unsupported alg"));
        }
        let kid = hdr
            .get("kid")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or(OidcVerifyError::Invalid("missing kid"))?;

        let jwk = self.get_key(jwks_url, kid, now).await?;
        let sig_bytes = URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|_| OidcVerifyError::Invalid("invalid signature base64"))?;
        let signing_input = format!("{hdr_b64}.{pay_b64}");
        let rsa_pub = RsaPublicKeyComponents {
            n: jwk.n.as_slice(),
            e: jwk.e.as_slice(),
        };
        rsa_pub
            .verify(
                &RSA_PKCS1_2048_8192_SHA256,
                signing_input.as_bytes(),
                &sig_bytes,
            )
            .map_err(|_| OidcVerifyError::Invalid("signature mismatch"))?;

        let pay_bytes = URL_SAFE_NO_PAD
            .decode(pay_b64)
            .map_err(|_| OidcVerifyError::Invalid("invalid payload base64"))?;
        let claims: Map<String, Value> = serde_json::from_slice(&pay_bytes)
            .map_err(|_| OidcVerifyError::Invalid("invalid payload json"))?;

        let now_ts = now.timestamp() as f64;
        if let Some(exp) = claims.get("exp") {
            let exp_ts = exp
                .as_f64()
                .ok_or(OidcVerifyError::Invalid("invalid exp"))?;
            if now_ts >= exp_ts {
                return Err(OidcVerifyError::Expired);
            }
        } else {
            return Err(OidcVerifyError::Invalid("missing exp"));
        }
        if let Some(nbf) = claims.get("nbf") {
            let nbf_ts = nbf
                .as_f64()
                .ok_or(OidcVerifyError::Invalid("invalid nbf"))?;
            if nbf_ts > now_ts {
                return Err(OidcVerifyError::Invalid("token not yet valid"));
            }
        }

        let iss = claims
            .get("iss")
            .and_then(Value::as_str)
            .ok_or(OidcVerifyError::Invalid("missing iss"))?;
        if !expected_issuers.iter().any(|allowed| allowed == iss) {
            return Err(OidcVerifyError::Invalid("issuer mismatch"));
        }

        let aud_ok = match claims.get("aud") {
            Some(Value::String(a)) => expected_audiences.iter().any(|allowed| allowed == a),
            Some(Value::Array(arr)) => arr.iter().any(|item| {
                item.as_str()
                    .is_some_and(|a| expected_audiences.iter().any(|allowed| allowed == a))
            }),
            _ => false,
        };
        if !aud_ok {
            return Err(OidcVerifyError::Invalid("audience mismatch"));
        }

        Ok(claims)
    }
}

// ============================================================================
// AWS Signature Version 4 Signer for AWS Marketplace JSON-RPC APIs
// ============================================================================

/// Computes AWS Signature Version 4 `(x_amz_date, authorization_header)` for an
/// AWS Marketplace JSON-RPC POST request (`AwsMarketplaceAPI.ts`), delegating to
/// the shared signer in `ou-http-kit`.
pub fn sign_aws_sigv4_headers(
    access_key_id: &str,
    secret_access_key: &str,
    host: &str,
    target: &str,
    content_type: &str,
    payload: &[u8],
    now: DateTime<Utc>,
) -> (String, String) {
    let headers = sign_aws_request(&AwsSignInput {
        method: "POST",
        host,
        path: "/",
        query: &[],
        headers: &[("content-type", content_type), ("x-amz-target", target)],
        body: payload,
        access_key_id,
        secret_access_key,
        session_token: None,
        region: AWS_SIGNING_REGION,
        service: AWS_SIGNING_SERVICE,
        now,
    });
    let mut amz_date = String::new();
    let mut authorization = String::new();
    for (name, value) in headers {
        if name == "X-Amz-Date" {
            amz_date = value;
        } else if name == "Authorization" {
            authorization = value;
        }
    }
    (amz_date, authorization)
}
