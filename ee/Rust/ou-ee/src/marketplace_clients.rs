//! Production Cloud Marketplace HTTP purchase resolvers (AWS `ResolveCustomer`
//! with SigV4, Azure SaaS Fulfillment `resolve`, Google Cloud Procurement JWT +
//! account verification), RS256 OIDC JWKS verifier (Azure AD & GCP Pub/Sub), and
//! Pub/Sub / Vercel webhook event parsers (`#13902`).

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
use aws_lc_rs::{digest, hmac};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_notifications::aws_sts::aws_sts_host;
use parking_lot::{Mutex, RwLock};
use reqwest::Client;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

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
    /// Creates a new JWKS-backed RS256 verifier with a bounded HTTP timeout.
    pub fn new() -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
            .build()
            .unwrap_or_default();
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

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data)
        .as_ref()
        .to_vec()
}

/// Computes AWS Signature Version 4 `(x_amz_date, authorization_header)` for an
/// AWS Marketplace JSON-RPC POST request (`AwsMarketplaceAPI.ts`).
pub fn sign_aws_sigv4_headers(
    access_key_id: &str,
    secret_access_key: &str,
    host: &str,
    target: &str,
    content_type: &str,
    payload: &[u8],
    now: DateTime<Utc>,
) -> (String, String) {
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.format("%Y%m%d").to_string();
    let payload_hash = hex::encode(digest::digest(&digest::SHA256, payload));
    let canonical_headers = format!(
        "content-type:{content_type}\nhost:{host}\nx-amz-date:{amz_date}\nx-amz-target:{target}\n"
    );
    let signed_headers = "content-type;host;x-amz-date;x-amz-target";
    let canonical_request =
        format!("POST\n/\n\n{canonical_headers}\n{signed_headers}\n{payload_hash}");
    let canonical_hash = hex::encode(digest::digest(
        &digest::SHA256,
        canonical_request.as_bytes(),
    ));
    let scope = format!("{date_stamp}/{AWS_SIGNING_REGION}/{AWS_SIGNING_SERVICE}/aws4_request");
    let string_to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{canonical_hash}");

    let k_date = hmac_sha256(
        format!("AWS4{secret_access_key}").as_bytes(),
        date_stamp.as_bytes(),
    );
    let k_region = hmac_sha256(&k_date, AWS_SIGNING_REGION.as_bytes());
    let k_service = hmac_sha256(&k_region, AWS_SIGNING_SERVICE.as_bytes());
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes()));
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={access_key_id}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );
    (amz_date, authorization)
}

// ============================================================================
// Production HTTP MarketplacePurchaseResolver (AWS, Azure, GCP)
// ============================================================================

#[derive(Clone)]
struct AwsResolverConfig {
    access_key_id: String,
    secret_access_key: String,
    product_code: Option<String>,
    endpoint: String,
}

#[derive(Clone)]
struct AzureResolverConfig {
    client_id: String,
    client_secret: String,
    token_url: String,
    api_base_url: String,
}

#[derive(Clone)]
struct GcpResolverConfig {
    audience: String,
    issuer: String,
    jwks_url: String,
    provider_id: Option<String>,
    procurement_base_url: Option<String>,
    access_token: Option<String>,
}

/// Production [`MarketplacePurchaseResolver`] backed by real AWS Marketplace
/// Metering (`ResolveCustomer`), Microsoft Azure SaaS Fulfillment (`resolve`),
/// and Google Cloud Marketplace JWT + Procurement API verification.
pub struct HttpMarketplacePurchaseResolver {
    client: Client,
    verifier: Arc<OidcJwtVerifier>,
    aws: Option<AwsResolverConfig>,
    azure: Option<AzureResolverConfig>,
    gcp: Option<GcpResolverConfig>,
}

/// Never prints AWS secret keys, Azure client secrets, or GCP access tokens.
impl fmt::Debug for HttpMarketplacePurchaseResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpMarketplacePurchaseResolver")
            .field("aws_configured", &self.aws.is_some())
            .field("azure_configured", &self.azure.is_some())
            .field("gcp_configured", &self.gcp.is_some())
            .finish_non_exhaustive()
    }
}

impl HttpMarketplacePurchaseResolver {
    /// Builds the resolver from environment variables, sharing `verifier` with webhook handlers.
    pub fn from_env(env: &EnvSource, verifier: Arc<OidcJwtVerifier>) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
            .build()
            .unwrap_or_default();

        let aws = match (
            env.get_non_empty("AWS_MARKETPLACE_ACCESS_KEY_ID"),
            env.get_non_empty("AWS_MARKETPLACE_SECRET_ACCESS_KEY"),
        ) {
            (Some(access_key_id), Some(secret_access_key)) => Some(AwsResolverConfig {
                access_key_id,
                secret_access_key,
                product_code: env.get_non_empty("AWS_MARKETPLACE_PRODUCT_CODE"),
                endpoint: env
                    .get_non_empty("AWS_MARKETPLACE_METERING_ENDPOINT")
                    .unwrap_or_else(|| AWS_METERING_ENDPOINT.to_string()),
            }),
            _ => None,
        };

        let azure = match (
            env.get_non_empty("AZURE_MARKETPLACE_TENANT_ID"),
            env.get_non_empty("AZURE_MARKETPLACE_CLIENT_ID"),
            env.get_non_empty("AZURE_MARKETPLACE_CLIENT_SECRET"),
        ) {
            (Some(tenant_id), Some(client_id), Some(client_secret)) => {
                let token_url = env
                    .get_non_empty("AZURE_MARKETPLACE_TOKEN_URL")
                    .unwrap_or_else(|| {
                        format!("https://login.microsoftonline.com/{tenant_id}/oauth2/v2.0/token")
                    });
                let api_base_url = env
                    .get_non_empty("AZURE_MARKETPLACE_API_BASE_URL")
                    .unwrap_or_else(|| AZURE_SAAS_API_BASE_URL.to_string());
                Some(AzureResolverConfig {
                    client_id,
                    client_secret,
                    token_url,
                    api_base_url,
                })
            }
            _ => None,
        };

        let gcp_jwks = env
            .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_JWKS_URL")
            .unwrap_or_else(|| GOOGLE_CLOUD_SIGNUP_JWKS_URL.to_string());
        let gcp_aud = env
            .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_SIGNUP_AUDIENCE")
            .or_else(|| env.get_non_empty("HOST"));
        let gcp = gcp_aud.map(|audience| GcpResolverConfig {
            audience,
            issuer: env
                .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_SIGNUP_ISSUER")
                .unwrap_or_else(|| GOOGLE_CLOUD_SIGNUP_TOKEN_ISSUER.to_string()),
            jwks_url: gcp_jwks,
            provider_id: env.get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID"),
            procurement_base_url: env
                .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PROCUREMENT_BASE_URL"),
            access_token: env.get_non_empty("GOOGLE_CLOUD_MARKETPLACE_ACCESS_TOKEN"),
        });

        Self {
            client,
            verifier,
            aws,
            azure,
            gcp,
        }
    }

    async fn resolve_aws(
        &self,
        cfg: &AwsResolverConfig,
        token: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal> {
        let parsed_url = Url::parse(&cfg.endpoint).map_err(|_| MarketplaceTokenRefusal::Failed)?;
        let host = match (parsed_url.host_str(), parsed_url.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            _ => return Err(MarketplaceTokenRefusal::Failed),
        };
        let payload = serde_json::json!({ "RegistrationToken": token }).to_string();
        let content_type = "application/x-amz-json-1.1";
        let target = "AWSMPMeteringService.ResolveCustomer";
        let (amz_date, auth) = sign_aws_sigv4_headers(
            &cfg.access_key_id,
            &cfg.secret_access_key,
            &host,
            target,
            content_type,
            payload.as_bytes(),
            Utc::now(),
        );
        let resp = self
            .client
            .post(&cfg.endpoint)
            .header("content-type", content_type)
            .header("x-amz-target", target)
            .header("x-amz-date", amz_date)
            .header("authorization", auth)
            .body(payload)
            .send()
            .await
            .map_err(|_| MarketplaceTokenRefusal::Failed)?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .map_err(|_| MarketplaceTokenRefusal::Failed)?;
        if !status.is_success() {
            let err_type = body
                .get("__type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if err_type.contains("ExpiredToken") || err_type.contains("InvalidToken") {
                return Err(MarketplaceTokenRefusal::NotLive);
            }
            return Err(MarketplaceTokenRefusal::Failed);
        }
        let product_code = body
            .get("ProductCode")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let Some(ref expected_code) = cfg.product_code {
            if product_code != expected_code {
                return Err(MarketplaceTokenRefusal::Refused(
                    "This AWS Marketplace link is for a different product.",
                ));
            }
        }
        // The buyer's account is what its usage is metered against
        // (`resolveCustomer`); a purchase is recorded by its license, read back
        // by its agreement (`registerBuyer`).
        let read = |value: Option<&Value>| {
            value
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        let customer =
            read(body.get("CustomerAWSAccountId")).ok_or(MarketplaceTokenRefusal::Failed)?;
        let license = read(body.get("LicenseArn")).ok_or(MarketplaceTokenRefusal::Refused(
            "AWS did not say which license this purchase is. Open OneUptime from AWS Marketplace again.",
        ))?;
        Ok(ResolvedMarketplacePurchase {
            external_subscription_id: license,
            external_customer_id: Some(customer),
            external_entitlement_id: read(body.get("Metadata").and_then(|m| m.get("AgreementId"))),
        })
    }

    async fn fetch_azure_access_token(
        &self,
        cfg: &AzureResolverConfig,
    ) -> Result<String, MarketplaceTokenRefusal> {
        // Entra ID v2.0 token endpoint takes `scope=<resource>/.default` (Node AzureMarketplaceAPI.ts:470-476).
        let scope = format!("{AZURE_MARKETPLACE_API_RESOURCE_ID}/.default");
        let token_resp = self
            .client
            .post(&cfg.token_url)
            .form(&[
                ("grant_type", "client_credentials"),
                ("client_id", cfg.client_id.as_str()),
                ("client_secret", cfg.client_secret.as_str()),
                ("scope", scope.as_str()),
            ])
            .send()
            .await
            .map_err(|_| MarketplaceTokenRefusal::Failed)?;
        if !token_resp.status().is_success() {
            return Err(MarketplaceTokenRefusal::Failed);
        }
        let token_body: Value = token_resp
            .json()
            .await
            .map_err(|_| MarketplaceTokenRefusal::Failed)?;
        token_body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .ok_or(MarketplaceTokenRefusal::Failed)
    }

    async fn resolve_azure(
        &self,
        cfg: &AzureResolverConfig,
        token: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal> {
        let access_token = self.fetch_azure_access_token(cfg).await?;

        let resolve_url = format!(
            "{}/saas/subscriptions/resolve?api-version=2018-08-31",
            cfg.api_base_url.trim_end_matches('/')
        );
        let resp = self
            .client
            .post(resolve_url)
            .bearer_auth(&access_token)
            .header("x-ms-marketplace-token", token)
            .send()
            .await
            .map_err(|_| MarketplaceTokenRefusal::Failed)?;
        let status = resp.status();
        if status.is_client_error() {
            return Err(MarketplaceTokenRefusal::NotLive);
        }
        if !status.is_success() {
            return Err(MarketplaceTokenRefusal::Failed);
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|_| MarketplaceTokenRefusal::Failed)?;
        let sub_id = body
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                body.get("subscription")
                    .and_then(|s| s.get("id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
            .ok_or(MarketplaceTokenRefusal::Failed)?;
        Ok(ResolvedMarketplacePurchase::new(sub_id))
    }

    async fn resolve_gcp(
        &self,
        cfg: &GcpResolverConfig,
        token: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal> {
        let claims = self
            .verifier
            .verify_rs256(
                token,
                &cfg.jwks_url,
                std::slice::from_ref(&cfg.issuer),
                std::slice::from_ref(&cfg.audience),
                Utc::now(),
            )
            .await
            .map_err(|err| match err {
                OidcVerifyError::Expired => MarketplaceTokenRefusal::NotLive,
                OidcVerifyError::Invalid(_) | OidcVerifyError::FetchFailed => {
                    MarketplaceTokenRefusal::Failed
                }
            })?;
        let account_id = claims
            .get("sub")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(MarketplaceTokenRefusal::Failed)?;

        if let (Some(base), Some(provider_id), Some(access_token)) = (
            cfg.procurement_base_url.as_deref(),
            cfg.provider_id.as_deref(),
            cfg.access_token.as_deref(),
        ) {
            let url = format!(
                "{}/providers/{provider_id}/accounts/{account_id}",
                base.trim_end_matches('/')
            );
            let resp = self
                .client
                .get(url)
                .bearer_auth(access_token)
                .send()
                .await
                .map_err(|_| MarketplaceTokenRefusal::Failed)?;
            if resp.status().is_client_error() {
                return Err(MarketplaceTokenRefusal::NotLive);
            }
            if !resp.status().is_success() {
                return Err(MarketplaceTokenRefusal::Failed);
            }
        }

        Ok(ResolvedMarketplacePurchase::new(account_id))
    }
}

#[async_trait]
impl MarketplacePurchaseResolver for HttpMarketplacePurchaseResolver {
    async fn resolve(
        &self,
        marketplace: CloudMarketplaceKind,
        token: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal> {
        match marketplace {
            CloudMarketplaceKind::Aws => match &self.aws {
                Some(cfg) => self.resolve_aws(cfg, token).await,
                None => Err(MarketplaceTokenRefusal::Failed),
            },
            CloudMarketplaceKind::Azure => match &self.azure {
                Some(cfg) => self.resolve_azure(cfg, token).await,
                None => Err(MarketplaceTokenRefusal::Failed),
            },
            CloudMarketplaceKind::GoogleCloud => match &self.gcp {
                Some(cfg) => self.resolve_gcp(cfg, token).await,
                None => Err(MarketplaceTokenRefusal::Failed),
            },
            CloudMarketplaceKind::Vercel => Err(MarketplaceTokenRefusal::Failed),
        }
    }
}

// ============================================================================
// GCP Pub/Sub & Vercel Webhook Event Parsers
// ============================================================================

/// Decoded Google Cloud Marketplace event from a Pub/Sub push envelope or direct JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GcpMarketplaceEvent {
    /// Event identifier (from `eventId` or Pub/Sub `message.messageId`) for replay protection.
    pub event_id: Option<String>,
    /// Marketplace event type (e.g. `ENTITLEMENT_ACTIVE`, `ENTITLEMENT_CANCELLED`, `ACCOUNT_DELETED`).
    pub event_type: String,
    /// Optional provider ID from the event payload.
    pub provider_id: Option<String>,
    /// Optional entitlement ID (`entitlement.id`).
    pub entitlement_id: Option<String>,
    /// Optional procurement account ID (`account.id`).
    pub account_id: Option<String>,
    /// Optional plan ID (`entitlement.newPendingPlan` or `entitlement.plan`).
    pub plan_id: Option<String>,
}

fn decode_base64_flex(raw: &str) -> Option<Vec<u8>> {
    let trimmed = raw.trim();
    BASE64_STD
        .decode(trimmed)
        .or_else(|_| URL_SAFE.decode(trimmed))
        .or_else(|_| URL_SAFE_NO_PAD.decode(trimmed))
        .ok()
}

fn parse_gcp_event_object(
    obj: &Map<String, Value>,
    fallback_id: Option<String>,
) -> Option<GcpMarketplaceEvent> {
    let event_type = obj.get("eventType").and_then(Value::as_str).unwrap_or("");
    let entitlement_obj = obj.get("entitlement").and_then(Value::as_object);
    let account_obj = obj.get("account").and_then(Value::as_object);
    if event_type.is_empty() && entitlement_obj.is_none() && account_obj.is_none() {
        return None;
    }
    let event_id = obj
        .get("eventId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or(fallback_id);
    let provider_id = obj
        .get("providerId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let entitlement_id = entitlement_obj
        .and_then(|e| e.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let account_id = account_obj
        .and_then(|a| a.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let plan_id = entitlement_obj
        .and_then(|e| e.get("newPendingPlan").or_else(|| e.get("plan")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    Some(GcpMarketplaceEvent {
        event_id,
        event_type: if event_type.is_empty() {
            "ENTITLEMENT_ACTIVE".to_string()
        } else {
            event_type.to_string()
        },
        provider_id,
        entitlement_id,
        account_id,
        plan_id,
    })
}

/// Parses a Google Cloud Pub/Sub push envelope (`{ "message": { "data": "<base64>" } }`)
/// or direct marketplace event JSON into [`GcpMarketplaceEvent`].
pub fn parse_gcp_pubsub_event(body: &Value) -> Option<GcpMarketplaceEvent> {
    let root = body.as_object()?;
    if let Some(message) = root.get("message").and_then(Value::as_object) {
        let data_b64 = message.get("data").and_then(Value::as_str)?;
        let decoded = decode_base64_flex(data_b64)?;
        let inner: Value = serde_json::from_slice(&decoded).ok()?;
        let fallback_id = message
            .get("messageId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        return parse_gcp_event_object(inner.as_object()?, fallback_id);
    }
    parse_gcp_event_object(root, None)
}

/// Parsed Vercel Marketplace webhook event (`VercelMarketplaceWebhooks.ts`).
#[derive(Debug, Clone)]
pub struct VercelWebhookEvent {
    /// Event identifier for replay deduplication (`id`).
    pub id: String,
    /// Event type (e.g. `marketplace.invoice.overdue`, `integration-configuration.removed`).
    pub event_type: String,
    /// Event payload object (`payload`).
    pub payload: Map<String, Value>,
}

/// Parses a Vercel webhook JSON payload, returning `None` when not an object with a non-empty `type`.
pub fn parse_vercel_webhook_event(body: &[u8]) -> Option<VercelWebhookEvent> {
    let val: Value = serde_json::from_slice(body).ok()?;
    let obj = val.as_object()?;
    let event_type = obj
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let payload = obj
        .get("payload")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    Some(VercelWebhookEvent {
        id,
        event_type,
        payload,
    })
}

/// Extracts `installationId` from a Vercel webhook `payload` (`payload.installationId` or
/// `payload.configuration.id`).
pub fn vercel_event_installation_id(payload: &Map<String, Value>) -> Option<String> {
    payload
        .get("installationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            payload
                .get("configuration")
                .and_then(Value::as_object)
                .and_then(|c| c.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(ToString::to_string)
}

// ============================================================================
// AWS EventBridge & Legacy Event Parser (`AwsMarketplaceInbound.ts`)
// ============================================================================

/// Parsed AWS Marketplace event (EventBridge `aws.agreement-marketplace` or legacy SNS JSON).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsMarketplaceInboundEvent {
    /// External subscription/license identifier (`detail.license.arn`, `detail.agreement.id`,
    /// or legacy `licenseArn`/`subscriptionId`).
    pub external_id: String,
    /// Optional agreement/entitlement ID (`detail.agreement.id`).
    pub agreement_id: Option<String>,
    /// Canonical `MarketplaceSubscriptionStatus` (`"Active"`, `"Cancelled"`, `"Pending"`).
    pub status: &'static str,
    /// Raw event name (`detail-type` or legacy `action`).
    pub external_state: String,
    /// Optional offer/plan ID (`detail.offer.id`).
    pub offer_id: Option<String>,
}

/// Parses an AWS EventBridge event (`detail-type`, `source`, `detail.license.arn`,
/// `detail.agreement.id`) or legacy SNS marketplace event JSON.
pub fn parse_aws_marketplace_event(body: &Value) -> Option<AwsMarketplaceInboundEvent> {
    let obj = body.as_object()?;
    if let Some(detail_type) = obj
        .get("detail-type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let source = obj.get("source").and_then(Value::as_str).unwrap_or("");
        if !source.is_empty() && source != "aws.agreement-marketplace" {
            return None;
        }
        let detail = obj.get("detail").and_then(Value::as_object);
        let read_nested = |k1: &str, k2: &str| -> Option<String> {
            detail
                .and_then(|d| d.get(k1))
                .and_then(Value::as_object)
                .and_then(|nested| nested.get(k2))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };
        let license_arn = read_nested("license", "arn");
        let agreement_id = read_nested("agreement", "id");
        let offer_id = read_nested("offer", "id");
        let external_id = license_arn.or_else(|| agreement_id.clone())?;
        let status = if detail_type.starts_with("License Deprovisioned")
            || detail_type.starts_with("Purchase Agreement Ended")
        {
            "Cancelled"
        } else if detail_type.starts_with("License Updated")
            || detail_type.starts_with("Purchase Agreement Created")
        {
            "Active"
        } else {
            return None;
        };
        return Some(AwsMarketplaceInboundEvent {
            external_id,
            agreement_id,
            status,
            external_state: detail_type.to_string(),
            offer_id,
        });
    }

    let external_id = obj
        .get("licenseArn")
        .or_else(|| obj.get("subscriptionId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let status = match action {
        "unsubscribe-success" | "unsubscribe-pending" => "Cancelled",
        "entitlement-updated" | "subscribe-success" => "Active",
        _ => "Pending",
    };
    Some(AwsMarketplaceInboundEvent {
        external_id,
        agreement_id: None,
        status,
        external_state: action.to_string(),
        offer_id: None,
    })
}

/// Confirms an Azure Marketplace SaaS Fulfillment webhook operation (`ChangePlan`,
/// `ChangeQuantity`, `Reinstate`) back to Microsoft (`PATCH .../operations/{opId}`).
#[allow(clippy::too_many_arguments)]
pub async fn confirm_azure_webhook_operation(
    client: &Client,
    token_url: &str,
    api_base_url: &str,
    client_id: &str,
    client_secret: &str,
    subscription_id: &str,
    operation_id: &str,
    plan_id: Option<&str>,
    quantity: Option<i32>,
) -> Result<(), String> {
    let scope = format!("{AZURE_MARKETPLACE_API_RESOURCE_ID}/.default");
    let token_resp = client
        .post(token_url)
        .form(&[
            ("grant_type", "client_credentials"),
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("scope", scope.as_str()),
        ])
        .send()
        .await
        .map_err(|e| format!("azure token request failed: {e}"))?;
    if !token_resp.status().is_success() {
        return Err(format!("azure token HTTP {}", token_resp.status()));
    }
    let token_body: Value = token_resp
        .json()
        .await
        .map_err(|e| format!("azure token decode failed: {e}"))?;
    let access_token = token_body
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "azure token missing access_token".to_string())?;

    let mut patch_body = serde_json::json!({ "status": "Success" });
    if let Some(plan) = plan_id {
        patch_body["planId"] = serde_json::json!(plan);
    }
    if let Some(qty) = quantity {
        patch_body["quantity"] = serde_json::json!(qty);
    }
    let op_url = format!(
        "{}/saas/subscriptions/{subscription_id}/operations/{operation_id}?api-version=2018-08-31",
        api_base_url.trim_end_matches('/')
    );
    let resp = client
        .patch(op_url)
        .bearer_auth(access_token)
        .json(&patch_body)
        .send()
        .await
        .map_err(|e| format!("azure operation confirm failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("azure operation confirm HTTP {}", resp.status()));
    }
    Ok(())
}

// ============================================================================
// Self-Hosted Kubernetes Marketplace Reporters (`ee/Server/Marketplace/Reporters`)
// ============================================================================

/// Errors that mean the buyer's account may not use the product, or never
/// subscribed: the marketplace's "no" (`AWS_NOT_ENTITLED_ERROR_CODES`).
pub const AWS_NOT_ENTITLED_ERROR_CODES: &[&str] = &[
    "CustomerNotEntitledException",
    "CustomerNotSubscribedException",
];

/// Errors that mean the installation is set up wrong - the wrong Region, no
/// permission, a product code or dimension AWS does not know - which an operator
/// must fix (`AWS_SETUP_ERROR_CODES`).
pub const AWS_SETUP_ERROR_CODES: &[&str] = &[
    "InvalidEndpointRegionException",
    "InvalidProductCodeException",
    "InvalidUsageDimensionException",
    "PlatformNotSupportedException",
    "UnauthorizedException",
    "AccessDeniedException",
    "UnrecognizedClientException",
    "InvalidSignatureException",
    "ExpiredTokenException",
];

/// Microsoft's statuses that mean the resource cannot be billed: not, or no longer,
/// bought (`AZURE_NOT_ENTITLED_STATUSES`).
pub const AZURE_NOT_ENTITLED_STATUSES: &[&str] = &["ResourceNotActive", "ResourceNotFound"];

/// Microsoft's statuses for something it cannot take from this installation - the
/// wrong identity, plan or dimension - which an operator must fix (`AZURE_SETUP_STATUSES`).
pub const AZURE_SETUP_STATUSES: &[&str] = &[
    "ResourceNotAuthorized",
    "InvalidDimension",
    "InvalidQuantity",
    "BadArgument",
];

/// Service Control's refusals that mean the consumer can no longer be billed: the
/// plan was cancelled, billing turned off or the project deleted
/// (`GOOGLE_CLOUD_NOT_ENTITLED_CODES`).
pub const GOOGLE_CLOUD_NOT_ENTITLED_CODES: &[&str] = &[
    "SERVICE_NOT_ACTIVATED",
    "BILLING_DISABLED",
    "PROJECT_DELETED",
    "PROJECT_INVALID",
    "CONSUMER_INVALID",
];

/// Service Control report errors (gRPC codes) worth sending the same report again for.
const GOOGLE_CLOUD_RETRYABLE_STATUS_CODES: &[&str] = &[
    "2",
    "4",
    "8",
    "10",
    "13",
    "14",
    "UNKNOWN",
    "DEADLINE_EXCEEDED",
    "RESOURCE_EXHAUSTED",
    "ABORTED",
    "INTERNAL",
    "UNAVAILABLE",
];

/// The longest `ClientToken` AWS takes.
const AWS_METER_USAGE_CLIENT_TOKEN_MAX_LENGTH: usize = 64;
/// The largest `UsageQuantity` AWS takes.
const AWS_METER_USAGE_MAX_QUANTITY: u64 = 2_147_483_647;
/// How the reporter's STS sessions are named in the buyer's CloudTrail.
const MARKETPLACE_ROLE_SESSION_NAME_PREFIX: &str = "oneuptime-marketplace";
/// How long STS may take to answer (`STS_TIMEOUT_MS`).
const STS_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the instance metadata service may take.
const IMDS_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest token file read (`MAX_TOKEN_FILE_LENGTH`).
const MAX_TOKEN_FILE_LENGTH: usize = 64 * 1024;
/// How much of a source's own words goes into a message (`MAX_DETAIL_LENGTH`).
const MAX_STS_DETAIL_LENGTH: usize = 300;
/// Credentials and tokens are fetched again this long before they expire.
const REFRESH_BEFORE_EXPIRY_MS: i64 = 5 * 60 * 1000;
/// Credentials STS gave without an expiry are fetched again after this.
const CREDENTIALS_WITHOUT_EXPIRY_REUSE_MS: i64 = 15 * 60 * 1000;
/// The hour every self-hosted report covers.
const REPORT_HOUR_MS: i64 = 60 * 60 * 1000;

/// Azure's instance metadata service, on every AKS node.
const AZURE_IMDS_ORIGIN: &str = "http://169.254.169.254";
const AZURE_IMDS_TOKEN_PATH: &str = "/metadata/identity/oauth2/token";
const AZURE_METERING_ORIGIN: &str = "https://marketplaceapi.microsoft.com";
const AZURE_BATCH_USAGE_EVENT_PATH: &str = "/api/batchUsageEvent?api-version=2018-08-31";
const GOOGLE_TOKEN_ORIGIN: &str = "https://oauth2.googleapis.com";
const GOOGLE_SERVICE_CONTROL_ORIGIN: &str = "https://servicecontrol.googleapis.com";
const GOOGLE_PROCUREMENT_ORIGIN: &str = "https://cloudcommerceprocurement.googleapis.com";

/// Temporary AWS credentials for the pod's IAM role, as STS gave them.
#[derive(Clone)]
struct AwsSessionCredentials {
    access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
    expires_at: Option<DateTime<Utc>>,
}

/// One usage event's fate, as Microsoft answered it (`AzureUsageEventResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct AzureUsageEventResult {
    /// Microsoft's own word for it: `Accepted`, `Duplicate`, `Expired`...
    pub status: String,
    /// Its usage event's ID.
    pub usage_event_id: Option<String>,
    /// For `Duplicate`: the quantity of the event Microsoft kept for that hour.
    pub kept_quantity: Option<f64>,
    /// What Microsoft said.
    pub message: String,
}

/// The production [`SelfHostedUsageTransport`] for each marketplace
/// (`SelfHostedMarketplaceConfig.createReporter`): AWS Marketplace's `MeterUsage`,
/// signed with the temporary credentials STS gives the pod's IAM role
/// (`AwsContainerMeteringAPI`, `MarketplaceAwsCredentials`); Microsoft's custom
/// meter, with the token the instance metadata service gives the extension's
/// managed identity (`AzureKubernetesAppMeteringAPI`); and Google's Service
/// Control, with the deployment's reporting key (`GoogleCloudMarketplaceAPI`).
/// One per process and settings: each caches its credentials or token.
pub struct HttpSelfHostedUsageTransport {
    client: Client,
    config: SelfHostedMarketplaceConfig,
    /// `AWS_ROLE_ARN`, the role IRSA put on the service account.
    role_arn: String,
    /// `AWS_ROLE_SESSION_NAME`, when the pod names its sessions.
    role_session_name: String,
    /// Where the marketplace's metering API is, in place of its real origin (tests).
    api_origin: Option<String>,
    /// Where its credentials or tokens come from, in place of the real one (tests).
    token_origin: Option<String>,
    /// The STS session and when to fetch it again (ms).
    aws_credentials: Mutex<Option<(AwsSessionCredentials, i64)>>,
    /// The managed identity's token and when it expires (ms).
    azure_token: Mutex<Option<(String, i64)>>,
    google: Option<GoogleCloudMarketplaceApi>,
}

impl fmt::Debug for HttpSelfHostedUsageTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpSelfHostedUsageTransport")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl HttpSelfHostedUsageTransport {
    /// The reporter for `config`, reading the pod's IAM role from `env`.
    pub fn from_env(config: SelfHostedMarketplaceConfig, env: &EnvSource) -> Self {
        let client = marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT);
        let google = match &config {
            SelfHostedMarketplaceConfig::GoogleCloud {
                service_name,
                reporting_key,
                ..
            } => GoogleServiceAccountKey::parse(reporting_key).map(|key| {
                // Only Service Control is called: no procurement partner ID is needed.
                GoogleCloudMarketplaceApi::new(client.clone(), "", key, Some(service_name.clone()))
            }),
            _ => None,
        };
        let read = |name: &str| env.get(name).map(str::trim).unwrap_or_default().to_string();
        Self {
            client,
            role_arn: read("AWS_ROLE_ARN"),
            role_session_name: read("AWS_ROLE_SESSION_NAME"),
            config,
            api_origin: None,
            token_origin: None,
            aws_credentials: Mutex::new(None),
            azure_token: Mutex::new(None),
            google,
        }
    }

    /// Sends usage to `origin` in place of the marketplace's own (tests):
    /// `{origin}/` for AWS, `{origin}/api/batchUsageEvent` for Microsoft,
    /// `{origin}/v1/services/...` for Google.
    pub fn with_api_origin(mut self, origin: impl Into<String>) -> Self {
        self.api_origin = Some(origin.into().trim_end_matches('/').to_string());
        self.refresh_google_endpoints();
        self
    }

    /// Asks `origin` for credentials in place of the real service (tests): STS at
    /// `{origin}/`, the instance metadata service at
    /// `{origin}/metadata/identity/oauth2/token`, Google's at `{origin}/token`.
    pub fn with_token_origin(mut self, origin: impl Into<String>) -> Self {
        self.token_origin = Some(origin.into().trim_end_matches('/').to_string());
        self.refresh_google_endpoints();
        self
    }

    fn refresh_google_endpoints(&mut self) {
        let origin =
            |set: &Option<String>, real: &str| set.clone().unwrap_or_else(|| real.to_string());
        let endpoints = GoogleCloudEndpoints {
            token_url: format!("{}/token", origin(&self.token_origin, GOOGLE_TOKEN_ORIGIN)),
            procurement_base_url: format!("{GOOGLE_PROCUREMENT_ORIGIN}/v1"),
            service_control_base_url: format!(
                "{}/v1",
                origin(&self.api_origin, GOOGLE_SERVICE_CONTROL_ORIGIN)
            ),
        };
        self.google = self.google.take().map(|api| api.with_endpoints(endpoints));
    }

    // ------------------------------------------------------------------------
    // AWS (`AwsContainerMeteringAPI`, `MarketplaceAwsCredentials`)
    // ------------------------------------------------------------------------

    /// One `MeterUsage` record, as `AwsSelfHostedReporter.report` sends it.
    async fn report_aws(
        &self,
        product_code: &str,
        region: &str,
        token_file: &str,
        report: &SelfHostedUsageReport,
    ) -> SelfHostedUsageOutcome {
        match self
            .meter_usage(product_code, region, token_file, report)
            .await
        {
            Ok(metering_record_id) => SelfHostedUsageOutcome::Accepted {
                report_id: metering_record_id,
            },
            Err(err) => aws_outcome(err),
        }
    }

    /// Sends one record and returns the metering record ID AWS gave it
    /// (`meterUsage`), at the Metering Service of the Region the pod runs in.
    async fn meter_usage(
        &self,
        product_code: &str,
        region: &str,
        token_file: &str,
        report: &SelfHostedUsageReport,
    ) -> Result<String, MarketplaceApiError> {
        validate_meter_usage(product_code, report)?;
        let credentials = self.aws_credentials(region, token_file).await?;
        let metering_origin = format!("https://{}", aws_metering_host(region));
        let url = format!(
            "{}/",
            self.api_origin.as_deref().unwrap_or(&metering_origin)
        );
        let payload = serde_json::json!({
            "ProductCode": product_code,
            "Timestamp": report.hour_start.timestamp(),
            "UsageDimension": SELF_HOSTED_USAGE_DIMENSION,
            "UsageQuantity": report.quantity,
            "ClientToken": report.idempotency_key,
        });
        let response = send_aws_json_request(
            &self.client,
            &url,
            "AWSMPMeteringService.MeterUsage",
            "application/x-amz-json-1.1",
            &payload,
            AwsSigningKey {
                access_key_id: &credentials.access_key_id,
                secret_access_key: &credentials.secret_access_key,
                session_token: credentials.session_token.as_deref(),
            },
            region,
            AWS_SIGNING_SERVICE,
            Utc::now(),
        )
        .await
        .map_err(|reason| {
            MarketplaceApiError::new(
                format!("AWS Marketplace MeterUsage request failed: {reason}"),
                None,
                true,
            )
        })?;
        if !is_success(response.status) {
            let error_type = read_aws_error_type(&response.body);
            if matches!(
                error_type.as_str(),
                "ExpiredTokenException" | "UnrecognizedClientException"
            ) {
                // The cached session is no good any more; the next attempt gets a new one.
                *self.aws_credentials.lock() = None;
            }
            let retryable = is_retryable_status(response.status)
                || matches!(
                    error_type.as_str(),
                    "ThrottlingException"
                        | "InternalServiceErrorException"
                        | "ExpiredTokenException"
                );
            let named = if error_type.is_empty() {
                String::new()
            } else {
                format!(", {error_type}")
            };
            return Err(MarketplaceApiError::new(
                format!(
                    "AWS Marketplace MeterUsage failed (HTTP {}{named}): {}",
                    response.status,
                    summarize(&response.body)
                ),
                Some(response.status),
                retryable,
            )
            .with_body(response.body)
            .with_code(error_type));
        }
        parse_json_object(&response.body)
            .and_then(|body| {
                body.get("MeteringRecordId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string)
            })
            .ok_or_else(|| {
                MarketplaceApiError::new(
                    "AWS MeterUsage answered without a metering record ID.",
                    Some(200),
                    true,
                )
            })
    }

    /// The role's temporary credentials, from the cache until five minutes before
    /// they expire (`AwsDefaultCredentialChain.getCredentials`).
    async fn aws_credentials(
        &self,
        region: &str,
        token_file: &str,
    ) -> Result<AwsSessionCredentials, MarketplaceApiError> {
        if let Some((credentials, refresh_at_ms)) = self.aws_credentials.lock().clone() {
            if refresh_at_ms > Utc::now().timestamp_millis() {
                return Ok(credentials);
            }
        }
        let credentials = self
            .assume_role_with_web_identity(region, token_file)
            .await?;
        let refresh_at_ms =
            credentials_refresh_at_ms(credentials.expires_at, Utc::now().timestamp_millis());
        *self.aws_credentials.lock() = Some((credentials.clone(), refresh_at_ms));
        Ok(credentials)
    }

    /// IRSA: the pod's projected service account token, traded at STS for an hour of
    /// the role's credentials (`fromWebIdentity`), in the Region the usage goes to.
    async fn assume_role_with_web_identity(
        &self,
        region: &str,
        token_file: &str,
    ) -> Result<AwsSessionCredentials, MarketplaceApiError> {
        let role_arn = self.role_arn.as_str();
        if !role_arn.starts_with("arn:") || !is_header_safe(role_arn) {
            return Err(MarketplaceApiError::new(
                "AWS_ROLE_ARN is not the ARN of an IAM role. Set it to one, such as arn:aws:iam::111122223333:role/oneuptime.",
                None,
                false,
            ));
        }
        let token = read_web_identity_token(token_file).await?;
        let host = aws_sts_host(region);
        let session_name = if is_role_session_name(&self.role_session_name) {
            self.role_session_name.clone()
        } else {
            format!(
                "{MARKETPLACE_ROLE_SESSION_NAME_PREFIX}-{}",
                Utc::now().timestamp_millis()
            )
        };
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("Action", "AssumeRoleWithWebIdentity")
            .append_pair("Version", "2011-06-15")
            .append_pair("RoleArn", role_arn)
            .append_pair("RoleSessionName", &session_name)
            .append_pair("WebIdentityToken", &token)
            .finish();
        let sts_origin = format!("https://{host}");
        let url = format!("{}/", self.token_origin.as_deref().unwrap_or(&sts_origin));
        let request = self
            .client
            .post(url)
            .timeout(STS_TIMEOUT)
            .header(
                "Content-Type",
                "application/x-www-form-urlencoded; charset=utf-8",
            )
            .header("Accept", "application/json")
            .body(body);
        let answer = send_marketplace_request(request).await.map_err(|reason| {
            MarketplaceApiError::new(
                format!("AWS STS could not be reached at {host}: {}. Check that this server can reach it over HTTPS (port 443).", redact(&reason, &token)),
                None,
                true,
            )
        })?;
        if !is_success(answer.status) {
            return Err(explain_sts_error(&answer, role_arn, &token));
        }
        read_sts_credentials(&answer.body).ok_or_else(|| {
            MarketplaceApiError::new(
                format!("AWS STS answered without credentials for the role {role_arn}. It is asked again on the next try."),
                None,
                true,
            )
        })
    }

    // ------------------------------------------------------------------------
    // Microsoft (`AzureKubernetesAppMeteringAPI`)
    // ------------------------------------------------------------------------

    /// One usage event, as `AzureSelfHostedReporter.report` sends it.
    async fn report_azure(
        &self,
        resource_id: &str,
        plan_id: &str,
        client_id: &str,
        report: &SelfHostedUsageReport,
    ) -> SelfHostedUsageOutcome {
        match self
            .emit_usage_event(resource_id, plan_id, client_id, report)
            .await
        {
            Ok(result) => azure_outcome(&result, report.quantity),
            Err(err) => unanswered_outcome(err),
        }
    }

    /// Sends one usage event through the batch endpoint and returns what Microsoft
    /// made of it (`emitUsageEvent`).
    async fn emit_usage_event(
        &self,
        resource_id: &str,
        plan_id: &str,
        client_id: &str,
        report: &SelfHostedUsageReport,
    ) -> Result<AzureUsageEventResult, MarketplaceApiError> {
        validate_usage_event(resource_id, plan_id, report)?;
        let token = self.azure_access_token(client_id).await?;
        let request_id = uuid::Uuid::new_v4().to_string();
        let origin = self.api_origin.as_deref().unwrap_or(AZURE_METERING_ORIGIN);
        let body = serde_json::json!({
            "request": [{
                "resourceUri": resource_id,
                "planId": plan_id,
                "dimension": SELF_HOSTED_USAGE_DIMENSION,
                "quantity": report.quantity,
                "effectiveStartTime": iso_millis(report.hour_start),
            }],
        });
        let request = self
            .client
            .post(format!("{origin}{AZURE_BATCH_USAGE_EVENT_PATH}"))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .header("x-ms-requestid", &request_id)
            .header("x-ms-correlationid", &request_id)
            .body(body.to_string());
        let response = send_marketplace_request(request).await.map_err(|reason| {
            MarketplaceApiError::new(
                format!("Microsoft Marketplace usage event request failed: {reason}"),
                None,
                true,
            )
        })?;
        if matches!(response.status, 401 | 403) {
            // The cached token is no good; the next attempt asks for a new one.
            *self.azure_token.lock() = None;
            return Err(MarketplaceApiError::new(
                format!(
                    "Microsoft Marketplace refused the token for the extension's managed identity (HTTP {}): {}",
                    response.status,
                    summarize(&response.body)
                ),
                Some(response.status),
                true,
            )
            .with_code("Forbidden"));
        }
        if !is_success(response.status) {
            return Err(MarketplaceApiError::new(
                format!(
                    "Microsoft Marketplace usage event failed (HTTP {}): {}",
                    response.status,
                    summarize(&response.body)
                ),
                Some(response.status),
                is_retryable_status(response.status),
            )
            .with_body(response.body));
        }
        read_batch_result(&response.body).ok_or_else(|| {
            MarketplaceApiError::new(
                format!(
                    "Microsoft Marketplace answered the usage event without a result: {}",
                    summarize(&response.body)
                ),
                Some(response.status),
                true,
            )
        })
    }

    /// A token for the metering service, from the instance metadata service, for the
    /// extension's managed identity, cached until five minutes before it expires
    /// (`getAccessToken`).
    async fn azure_access_token(&self, client_id: &str) -> Result<String, MarketplaceApiError> {
        let now_ms = Utc::now().timestamp_millis();
        if let Some((token, expires_at_ms)) = self.azure_token.lock().clone() {
            if now_ms < expires_at_ms - REFRESH_BEFORE_EXPIRY_MS {
                return Ok(token);
            }
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("api-version", "2018-02-01")
            .append_pair("client_id", client_id)
            .append_pair("resource", AZURE_MARKETPLACE_METERING_RESOURCE)
            .finish();
        let origin = self.token_origin.as_deref().unwrap_or(AZURE_IMDS_ORIGIN);
        let request = self
            .client
            .get(format!("{origin}{AZURE_IMDS_TOKEN_PATH}?{query}"))
            .timeout(IMDS_TIMEOUT)
            .header("Metadata", "true");
        let response = send_marketplace_request(request).await.map_err(|reason| {
            MarketplaceApiError::new(
                format!("The Azure instance metadata service did not answer (is this running on AKS?): {reason}"),
                None,
                true,
            )
        })?;
        if !is_success(response.status) {
            // 400 is IMDS's "no such identity on this node": a setup problem.
            return Err(MarketplaceApiError::new(
                format!(
                    "The Azure instance metadata service gave no token for the extension's managed identity (HTTP {}): {}",
                    response.status,
                    summarize(&response.body)
                ),
                Some(response.status),
                is_retryable_status(response.status),
            ));
        }
        let body = parse_json_object(&response.body).unwrap_or_default();
        let Some(token) = body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
        else {
            return Err(MarketplaceApiError::new(
                "The Azure instance metadata service answered without an access token.",
                Some(response.status),
                true,
            ));
        };
        *self.azure_token.lock() = Some((token.to_string(), imds_token_expiry_ms(&body, now_ms)));
        Ok(token.to_string())
    }

    // ------------------------------------------------------------------------
    // Google Cloud (`GoogleCloudSelfHostedReporter`)
    // ------------------------------------------------------------------------

    /// Check, then report, one usage operation to Service Control.
    async fn report_google(
        &self,
        service_name: &str,
        consumer_id: &str,
        report: &SelfHostedUsageReport,
    ) -> SelfHostedUsageOutcome {
        let Some(api) = &self.google else {
            return SelfHostedUsageOutcome::Setup {
                detail: "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_REPORTING_KEY is not a service account key: mount the reporting secret's reporting-key.".to_string(),
            };
        };
        let operation = GoogleCloudUsageOperation {
            // The report's own ID: the same on every retry, so Service Control counts it once.
            operation_id: report.idempotency_key.clone(),
            operation_name: "OneUptime Enterprise usage".to_string(),
            consumer_id: consumer_id.to_string(),
            start_time: report.hour_start,
            end_time: report.hour_start + ChronoDuration::milliseconds(REPORT_HOUR_MS),
            metric_name: format!("{service_name}/{SELF_HOSTED_USAGE_DIMENSION}"),
            quantity: report.quantity,
            labels: None,
        };
        let check_errors = match api.check_usage(&operation, Utc::now()).await {
            Ok(errors) => errors,
            Err(err) => return unanswered_outcome(err),
        };
        if !check_errors.is_empty() {
            let detail = describe_service_control_errors(&check_errors);
            return if check_errors
                .iter()
                .any(|error| GOOGLE_CLOUD_NOT_ENTITLED_CODES.contains(&error.code.as_str()))
            {
                SelfHostedUsageOutcome::NotEntitled { detail }
            } else {
                SelfHostedUsageOutcome::Setup { detail }
            };
        }
        let report_errors = match api.report_usage(&operation, Utc::now()).await {
            Ok(errors) => errors,
            Err(err) => return unanswered_outcome(err),
        };
        if !report_errors.is_empty() {
            let detail = describe_service_control_errors(&report_errors);
            return if report_errors
                .iter()
                .all(|error| GOOGLE_CLOUD_RETRYABLE_STATUS_CODES.contains(&error.code.as_str()))
            {
                SelfHostedUsageOutcome::Retry { detail }
            } else {
                SelfHostedUsageOutcome::Setup { detail }
            };
        }
        SelfHostedUsageOutcome::Accepted {
            report_id: report.idempotency_key.clone(),
        }
    }
}

/// Azure Marketplace metering service resource ID (`AzureKubernetesAppMeteringAPI.ts`).
pub const AZURE_MARKETPLACE_METERING_RESOURCE: &str = AZURE_MARKETPLACE_API_RESOURCE_ID;

#[async_trait]
impl SelfHostedUsageTransport for HttpSelfHostedUsageTransport {
    fn marketplace(&self) -> CloudMarketplaceKind {
        self.config.marketplace()
    }

    fn max_report_age(&self) -> ChronoDuration {
        match self.config {
            SelfHostedMarketplaceConfig::Aws { .. } => ChronoDuration::hours(5),
            _ => ChronoDuration::hours(23),
        }
    }

    fn accepts_zero_quantity(&self) -> bool {
        !matches!(self.config, SelfHostedMarketplaceConfig::Azure { .. })
    }

    async fn report(&self, report: &SelfHostedUsageReport) -> SelfHostedUsageOutcome {
        match &self.config {
            SelfHostedMarketplaceConfig::Aws {
                product_code,
                region,
                web_identity_token_file,
            } => {
                self.report_aws(product_code, region, web_identity_token_file, report)
                    .await
            }
            SelfHostedMarketplaceConfig::Azure {
                resource_id,
                plan_id,
                client_id,
            } => {
                self.report_azure(resource_id, plan_id, client_id, report)
                    .await
            }
            SelfHostedMarketplaceConfig::GoogleCloud {
                service_name,
                consumer_id,
                ..
            } => self.report_google(service_name, consumer_id, report).await,
        }
    }
}

/// The Metering Service endpoint of `region` (`getEndpointHost`).
pub fn aws_metering_host(region: &str) -> String {
    let region = region.trim();
    let suffix = if region.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    format!("metering.marketplace.{region}.{suffix}")
}

/// An AWS failure as what the run acts on (`AwsSelfHostedReporter.toOutcome`).
fn aws_outcome(err: MarketplaceApiError) -> SelfHostedUsageOutcome {
    let detail = err.message;
    let code = err.code.as_str();
    if AWS_NOT_ENTITLED_ERROR_CODES.contains(&code) {
        SelfHostedUsageOutcome::NotEntitled { detail }
    } else if code == "TimestampOutOfBoundsException" {
        SelfHostedUsageOutcome::TooOld { detail }
    } else if matches!(
        code,
        "DuplicateRequestException" | "IdempotencyConflictException"
    ) {
        SelfHostedUsageOutcome::Conflict { detail }
    } else if AWS_SETUP_ERROR_CODES.contains(&code) || !err.is_retryable {
        SelfHostedUsageOutcome::Setup { detail }
    } else {
        SelfHostedUsageOutcome::Retry { detail }
    }
}

/// A call that got no answer about the report: an operator's to fix when it would
/// fail the same way again, otherwise sent again.
fn unanswered_outcome(err: MarketplaceApiError) -> SelfHostedUsageOutcome {
    if err.is_retryable {
        SelfHostedUsageOutcome::Retry {
            detail: err.message,
        }
    } else {
        SelfHostedUsageOutcome::Setup {
            detail: err.message,
        }
    }
}

/// What Microsoft made of an event as what the run acts on
/// (`AzureSelfHostedReporter.toOutcome`).
fn azure_outcome(result: &AzureUsageEventResult, quantity: u64) -> SelfHostedUsageOutcome {
    let detail = if result.message.is_empty() {
        result.status.clone()
    } else {
        format!("{}: {}", result.status, result.message)
    };
    let event_id = |fallback: &str| {
        result
            .usage_event_id
            .clone()
            .unwrap_or_else(|| fallback.to_string())
    };
    match result.status.as_str() {
        "Accepted" => SelfHostedUsageOutcome::Accepted {
            report_id: event_id("accepted"),
        },
        // Microsoft keeps the first event of an hour. The same quantity means an
        // earlier attempt at this very report landed; another, that the hour was
        // already billed differently.
        "Duplicate" if result.kept_quantity == Some(quantity as f64) => {
            SelfHostedUsageOutcome::Accepted {
                report_id: event_id("duplicate"),
            }
        }
        "Duplicate" => SelfHostedUsageOutcome::Conflict {
            detail: format!(
                "{detail} (Microsoft kept {} for this hour, this report has {quantity})",
                result
                    .kept_quantity
                    .map_or_else(|| "another quantity".to_string(), |kept| kept.to_string())
            ),
        },
        "Expired" => SelfHostedUsageOutcome::TooOld { detail },
        status if AZURE_NOT_ENTITLED_STATUSES.contains(&status) => {
            SelfHostedUsageOutcome::NotEntitled { detail }
        }
        status if AZURE_SETUP_STATUSES.contains(&status) => {
            SelfHostedUsageOutcome::Setup { detail }
        }
        _ => SelfHostedUsageOutcome::Retry { detail },
    }
}

/// The one result of a `batchUsageEvent` answer (`readBatchResult`).
pub fn read_batch_result(body: &str) -> Option<AzureUsageEventResult> {
    let parsed = parse_json_object(body)?;
    let first = parsed.get("result")?.as_array()?.first()?.as_object()?;
    let status = first
        .get("status")
        .and_then(Value::as_str)
        .filter(|status| !status.is_empty())?;
    let error = first.get("error").and_then(Value::as_object);
    let accepted = error
        .and_then(|error| error.get("additionalInfo"))
        .and_then(Value::as_object)
        .and_then(|info| info.get("acceptedMessage"))
        .and_then(Value::as_object);
    let usage_event_id = first
        .get("usageEventId")
        .filter(|id| !id.is_null())
        .or_else(|| accepted.and_then(|accepted| accepted.get("usageEventId")))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    Some(AzureUsageEventResult {
        status: status.to_string(),
        usage_event_id,
        kept_quantity: accepted
            .and_then(|accepted| accepted.get("quantity"))
            .and_then(Value::as_f64),
        message: error
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

/// When an IMDS token expires (`readTokenExpiry`): `expires_on` (seconds since the
/// epoch), else now + `expires_in`, else an hour from now. IMDS sends both as strings.
fn imds_token_expiry_ms(body: &Map<String, Value>, now_ms: i64) -> i64 {
    let seconds = |key: &str| {
        body.get(key)
            .and_then(number_of)
            .filter(|value| value.is_finite() && *value > 0.0)
    };
    // Seconds to milliseconds: far inside i64 for any date a token carries.
    match (seconds("expires_on"), seconds("expires_in")) {
        (Some(expires_on), _) => (expires_on * 1000.0) as i64,
        (None, Some(expires_in)) => now_ms + (expires_in * 1000.0) as i64,
        (None, None) => now_ms + REPORT_HOUR_MS,
    }
}

/// Refuses an event Microsoft would refuse (`validateEvent`).
fn validate_usage_event(
    resource_id: &str,
    plan_id: &str,
    report: &SelfHostedUsageReport,
) -> Result<(), MarketplaceApiError> {
    let mut problems = Vec::new();
    if !is_arm_resource_id(resource_id) {
        problems.push("the resource URI must be the ARM ID of the Kubernetes application (global.azure.extension.resourceId)");
    }
    if plan_id.is_empty() {
        problems.push("the plan ID is missing (global.azure.marketplace.planId)");
    }
    if report.quantity == 0 {
        problems.push("the quantity must be more than 0");
    }
    if problems.is_empty() {
        return Ok(());
    }
    Err(MarketplaceApiError::new(
        format!(
            "Refusing to send a Microsoft Marketplace usage event: {}.",
            problems.join("; ")
        ),
        None,
        false,
    ))
}

/// Refuses a record AWS would refuse (`validateRecord`).
fn validate_meter_usage(
    product_code: &str,
    report: &SelfHostedUsageReport,
) -> Result<(), MarketplaceApiError> {
    let mut problems = Vec::new();
    let is_product_code = (1..=255).contains(&product_code.len())
        && product_code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-/=:_.@".contains(&b));
    if !is_product_code {
        problems.push("the product code is not one AWS could have issued".to_string());
    }
    if report.quantity > AWS_METER_USAGE_MAX_QUANTITY {
        problems.push(format!(
            "the quantity must be a whole number from 0 to {AWS_METER_USAGE_MAX_QUANTITY}"
        ));
    }
    if report.idempotency_key.is_empty()
        || report.idempotency_key.len() > AWS_METER_USAGE_CLIENT_TOKEN_MAX_LENGTH
    {
        problems.push(format!(
            "the client token must be 1-{AWS_METER_USAGE_CLIENT_TOKEN_MAX_LENGTH} characters"
        ));
    }
    if problems.is_empty() {
        return Ok(());
    }
    Err(MarketplaceApiError::new(
        format!(
            "Refusing to send an AWS MeterUsage record: {}.",
            problems.join("; ")
        ),
        None,
        false,
    ))
}

/// Whether a value can go into an HTTP header as it is: one line of printable text
/// (`isHeaderSafe`).
fn is_header_safe(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(|c| c < '\u{20}' || c == '\u{7f}')
}

/// What STS takes as a `RoleSessionName`: 2 to 64 of `[\w+=,.@-]`.
fn is_role_session_name(value: &str) -> bool {
    (2..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+=,.@-".contains(&b))
}

/// The pod's web identity token (`readTokenFile`): read again for every exchange, as
/// the kubelet rotates it.
async fn read_web_identity_token(path: &str) -> Result<String, MarketplaceApiError> {
    let raw = tokio::fs::read_to_string(path).await.map_err(|err| {
        // Mounted by the platform, and rotated: a moment later it may be there.
        MarketplaceApiError::new(
            format!("The web identity token at {path} could not be read: {err}."),
            None,
            true,
        )
    })?;
    let token = raw.trim();
    if token.is_empty() {
        return Err(MarketplaceApiError::new(
            format!("The web identity token at {path} is empty."),
            None,
            true,
        ));
    }
    if token.len() > MAX_TOKEN_FILE_LENGTH || !is_header_safe(token) {
        return Err(MarketplaceApiError::new(
            format!("The web identity token at {path} is not a token: it is longer than 64 KB or holds a line break."),
            None,
            false,
        ));
    }
    Ok(token.to_string())
}

/// When credentials fetched at `fetched_at_ms` are fetched again
/// (`getRefreshAtMs`): five minutes before they expire, or halfway to it for ones
/// that expire sooner; ones without an expiry after fifteen minutes.
fn credentials_refresh_at_ms(expires_at: Option<DateTime<Utc>>, fetched_at_ms: i64) -> i64 {
    let Some(expires_at) = expires_at else {
        return fetched_at_ms + CREDENTIALS_WITHOUT_EXPIRY_REUSE_MS;
    };
    let expires_at_ms = expires_at.timestamp_millis();
    if expires_at_ms - REFRESH_BEFORE_EXPIRY_MS > fetched_at_ms {
        return expires_at_ms - REFRESH_BEFORE_EXPIRY_MS;
    }
    fetched_at_ms + ((expires_at_ms - fetched_at_ms) / 2).max(0)
}

/// An STS refusal in words that say what to change (`explainStsError`); the token
/// never reaches the message, whatever STS echoes.
fn explain_sts_error(
    answer: &MarketplaceHttpResponse,
    role_arn: &str,
    token: &str,
) -> MarketplaceApiError {
    let (code, message) = read_sts_error(&answer.body);
    let status = if code.is_empty() {
        format!("HTTP {}", answer.status)
    } else {
        format!("HTTP {} {code}", answer.status)
    };
    let said = said_part(&message, token);
    let retryable = is_retryable_status(answer.status)
        || matches!(
            code.as_str(),
            "Throttling" | "IDPCommunicationError" | "ExpiredTokenException"
        );
    let meaning = match code.as_str() {
        "AccessDenied" => format!("AWS STS did not let this server assume the role {role_arn} ({status}). Check that the role's trust policy allows sts:AssumeRoleWithWebIdentity for this cluster's OIDC provider and OneUptime's service account."),
        "InvalidIdentityToken" => format!("AWS STS did not accept this server's web identity token for the role {role_arn} ({status}). Check that the token's issuer, the cluster's OIDC provider, is an identity provider in IAM."),
        "ExpiredTokenException" => format!("This server's web identity token has expired ({status}). It is read again on the next try."),
        "IDPRejectedClaim" => format!("AWS STS did not accept a claim in this server's web identity token for the role {role_arn} ({status}). Check the conditions in the role's trust policy."),
        "RegionDisabledException" => format!("AWS STS is not turned on in this server's Region for the account of the role {role_arn} ({status}). Turn it on in IAM's account settings."),
        _ if retryable => format!("AWS STS could not give this server credentials just now ({status}). It is asked again on the next try."),
        _ => format!("AWS STS did not give this server credentials for the role {role_arn} ({status})."),
    };
    MarketplaceApiError::new(format!("{meaning}{said}"), None, retryable)
}

/// An STS error's code and words, from its JSON or its XML (`readStsError`).
fn read_sts_error(body: &str) -> (String, String) {
    let trimmed = body.trim();
    if trimmed.starts_with('{') {
        let error = parse_json_object(trimmed)
            .and_then(|parsed| parsed.get("Error").and_then(Value::as_object).cloned())
            .unwrap_or_default();
        let read = |key: &str| {
            error
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        return (read("Code"), read("Message"));
    }
    (
        read_xml_element(trimmed, "Code").unwrap_or_default(),
        read_xml_element(trimmed, "Message").unwrap_or_default(),
    )
}

/// `" AWS STS said: <words>."`, made safe to show (`saidPart`): the token replaced,
/// whitespace collapsed, cut to a line. Empty when STS said nothing.
fn said_part(text: &str, token: &str) -> String {
    let said = redact(text, token)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if said.is_empty() {
        return String::new();
    }
    let said = if said.chars().count() > MAX_STS_DETAIL_LENGTH {
        format!(
            "{}…",
            said.chars().take(MAX_STS_DETAIL_LENGTH).collect::<String>()
        )
    } else {
        said
    };
    let end = if said.ends_with(['.', '!', '?', '…']) {
        ""
    } else {
        "."
    };
    format!(" AWS STS said: {said}{end}")
}

/// `text` with every copy of `secret` replaced, for a secret long enough to find.
fn redact(text: &str, secret: &str) -> String {
    if secret.len() >= 4 {
        text.replace(secret, "[redacted]")
    } else {
        text.to_string()
    }
}

/// The credentials in an `AssumeRoleWithWebIdentity` answer: JSON when STS honoured
/// `Accept: application/json`, otherwise its XML (`readStsCredentials`).
fn read_sts_credentials(body: &str) -> Option<AwsSessionCredentials> {
    let trimmed = body.trim();
    if trimmed.starts_with('{') {
        let credentials = parse_json_object(trimmed)?
            .get("AssumeRoleWithWebIdentityResponse")?
            .get("AssumeRoleWithWebIdentityResult")?
            .get("Credentials")?
            .as_object()?
            .clone();
        let read = |key: &str| {
            credentials
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let expires_at = match credentials.get("Expiration") {
            // STS's JSON gives seconds since the epoch.
            Some(Value::Number(seconds)) => seconds
                .as_f64()
                .and_then(|s| DateTime::from_timestamp_millis((s * 1000.0) as i64)),
            other => other.and_then(Value::as_str).and_then(parse_expiration),
        };
        return to_session_credentials(
            read("AccessKeyId"),
            read("SecretAccessKey"),
            read("SessionToken"),
            expires_at,
        );
    }
    to_session_credentials(
        read_xml_element(trimmed, "AccessKeyId"),
        read_xml_element(trimmed, "SecretAccessKey"),
        read_xml_element(trimmed, "SessionToken"),
        read_xml_element(trimmed, "Expiration")
            .as_deref()
            .and_then(parse_expiration),
    )
}

fn parse_expiration(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|moment| moment.with_timezone(&Utc))
}

/// Credentials that can sign a request: every part one line of text (`toCredentials`).
fn to_session_credentials(
    access_key_id: Option<String>,
    secret_access_key: Option<String>,
    session_token: Option<String>,
    expires_at: Option<DateTime<Utc>>,
) -> Option<AwsSessionCredentials> {
    let access_key_id = access_key_id.unwrap_or_default().trim().to_string();
    let secret_access_key = secret_access_key.unwrap_or_default().trim().to_string();
    let session_token = session_token
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty());
    let safe = is_header_safe(&access_key_id)
        && is_header_safe(&secret_access_key)
        && session_token.as_deref().is_none_or(is_header_safe);
    safe.then_some(AwsSessionCredentials {
        access_key_id,
        secret_access_key,
        session_token,
        expires_at,
    })
}

/// The text of the first `<name>...</name>` of a short XML answer, with the five
/// predefined entities decoded (`readXmlElement`).
fn read_xml_element(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find(&close)?;
    Some(
        xml[start..end]
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&")
            .trim()
            .to_string(),
    )
}

/// Service Control's errors in a line (`describe`).
fn describe_service_control_errors(errors: &[GoogleCloudServiceControlError]) -> String {
    errors
        .iter()
        .map(|error| {
            if error.detail.is_empty() {
                error.code.clone()
            } else {
                format!("{}: {}", error.code, error.detail)
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::{patch, post};
    use axum::{Json, Router};
    use serde_json::json;

    #[test]
    fn parses_aws_eventbridge_and_legacy_events() {
        let eb_ended = json!({
            "source": "aws.agreement-marketplace",
            "detail-type": "Purchase Agreement Ended",
            "detail": {
                "agreement": { "id": "agmt-1" },
                "license": { "arn": "arn:aws:license-manager::123:license:l-1" },
                "offer": { "id": "offer-1" }
            }
        });
        let parsed = parse_aws_marketplace_event(&eb_ended);
        assert_eq!(
            parsed,
            Some(AwsMarketplaceInboundEvent {
                external_id: "arn:aws:license-manager::123:license:l-1".to_string(),
                agreement_id: Some("agmt-1".to_string()),
                status: "Cancelled",
                external_state: "Purchase Agreement Ended".to_string(),
                offer_id: Some("offer-1".to_string()),
            })
        );

        let eb_updated = json!({
            "source": "aws.agreement-marketplace",
            "detail-type": "License Updated",
            "detail": { "agreement": { "id": "agmt-2" } }
        });
        assert_eq!(
            parse_aws_marketplace_event(&eb_updated).map(|e| (e.external_id, e.status)),
            Some(("agmt-2".to_string(), "Active"))
        );

        let eb_advisory = json!({
            "source": "aws.agreement-marketplace",
            "detail-type": "Purchase Agreement Advisory",
            "detail": { "agreement": { "id": "agmt-3" } }
        });
        assert!(parse_aws_marketplace_event(&eb_advisory).is_none());

        let eb_other_source = json!({
            "source": "aws.ec2",
            "detail-type": "License Updated",
            "detail": { "agreement": { "id": "agmt-4" } }
        });
        assert!(parse_aws_marketplace_event(&eb_other_source).is_none());

        let legacy_unsub = json!({
            "licenseArn": "lic-legacy",
            "action": "unsubscribe-success"
        });
        assert_eq!(
            parse_aws_marketplace_event(&legacy_unsub).map(|e| e.status),
            Some("Cancelled")
        );
        let legacy_sub = json!({ "subscriptionId": "sub-1", "action": "subscribe-success" });
        assert_eq!(
            parse_aws_marketplace_event(&legacy_sub).map(|e| e.status),
            Some("Active")
        );
        let legacy_other = json!({ "subscriptionId": "sub-1", "action": "pending-review" });
        assert_eq!(
            parse_aws_marketplace_event(&legacy_other).map(|e| e.status),
            Some("Pending")
        );
        assert!(parse_aws_marketplace_event(&json!("not-object")).is_none());
    }

    #[test]
    fn a_short_secret_is_not_looked_for_and_china_has_its_own_hosts() {
        assert_eq!(redact("AWS said abc", "abc"), "AWS said abc");
        assert_eq!(redact("AWS said abcd", "abcd"), "AWS said [redacted]");
        assert_eq!(
            aws_metering_host("cn-north-1"),
            "metering.marketplace.cn-north-1.amazonaws.com.cn"
        );
        assert_eq!(
            aws_metering_host(" eu-west-1 "),
            "metering.marketplace.eu-west-1.amazonaws.com"
        );
    }

    #[tokio::test]
    async fn azure_confirm_and_event_parsers_cover_all_outcomes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/oauth/token",
                post(|body: String| async move {
                    assert!(body.contains("scope="));
                    (StatusCode::OK, Json(json!({"access_token": "az-v2-tok"})))
                }),
            )
            .route(
                "/oauth/token-empty",
                post(|| async { (StatusCode::OK, Json(json!({}))) }),
            )
            .route(
                "/oauth/token-bad",
                post(|| async { (StatusCode::OK, "bad-json") }),
            )
            .route(
                "/oauth/token-500",
                post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/saas/subscriptions/sub-1/operations/op-1",
                patch(|| async { StatusCode::OK }),
            )
            .route(
                "/saas/subscriptions/sub-1/operations/op-fail",
                patch(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        // Azure confirm operation (verifies `scope=` v2.0 request and error paths).
        let client = Client::new();
        assert!(confirm_azure_webhook_operation(
            &client,
            &format!("http://{addr}/oauth/token"),
            &format!("http://{addr}"),
            "cid",
            "sec",
            "sub-1",
            "op-1",
            Some("pro"),
            Some(5),
        )
        .await
        .is_ok());
        assert!(confirm_azure_webhook_operation(
            &client,
            &format!("http://{addr}/oauth/token"),
            &format!("http://{addr}"),
            "cid",
            "sec",
            "sub-1",
            "op-fail",
            None,
            None,
        )
        .await
        .is_err());
        assert!(confirm_azure_webhook_operation(
            &client,
            &format!("http://{addr}/oauth/token-500"),
            &format!("http://{addr}"),
            "cid",
            "sec",
            "sub-1",
            "op-1",
            None,
            None,
        )
        .await
        .is_err());
        assert!(confirm_azure_webhook_operation(
            &client,
            &format!("http://{addr}/oauth/token-empty"),
            &format!("http://{addr}"),
            "cid",
            "sec",
            "sub-1",
            "op-1",
            None,
            None,
        )
        .await
        .is_err());
        assert!(confirm_azure_webhook_operation(
            &client,
            &format!("http://{addr}/oauth/token-bad"),
            &format!("http://{addr}"),
            "cid",
            "sec",
            "sub-1",
            "op-1",
            None,
            None,
        )
        .await
        .is_err());
        assert!(confirm_azure_webhook_operation(
            &client,
            "http://127.0.0.1:1/tok",
            &format!("http://{addr}"),
            "cid",
            "sec",
            "sub-1",
            "op-1",
            None,
            None,
        )
        .await
        .is_err());
        assert!(confirm_azure_webhook_operation(
            &client,
            &format!("http://{addr}/oauth/token"),
            "http://127.0.0.1:1",
            "cid",
            "sec",
            "sub-1",
            "op-1",
            None,
            None,
        )
        .await
        .is_err());

        // GCP Pub/Sub & Vercel webhook parsers.
        let inner_gcp = json!({
            "eventId": "ev-1",
            "eventType": "ENTITLEMENT_ACTIVE",
            "providerId": "prov-1",
            "entitlement": { "id": "ent-1", "newPendingPlan": "pro" },
            "account": { "id": "acc-1" }
        })
        .to_string();
        let pubsub_body = json!({
            "message": {
                "messageId": "msg-fallback",
                "data": BASE64_STD.encode(inner_gcp.as_bytes()),
            }
        });
        let parsed_gcp = parse_gcp_pubsub_event(&pubsub_body);
        assert_eq!(
            parsed_gcp.as_ref().and_then(|e| e.event_id.as_deref()),
            Some("ev-1")
        );
        assert_eq!(
            parsed_gcp.as_ref().and_then(|e| e.account_id.as_deref()),
            Some("acc-1")
        );
        assert_eq!(
            parsed_gcp.as_ref().and_then(|e| e.plan_id.as_deref()),
            Some("pro")
        );
        let urlsafe_gcp = json!({
            "message": {
                "messageId": "msg-2",
                "data": URL_SAFE_NO_PAD
                    .encode(json!({ "account": { "id": "acc-2" } }).to_string().as_bytes()),
            }
        });
        let parsed_gcp_2 = parse_gcp_pubsub_event(&urlsafe_gcp);
        assert_eq!(
            parsed_gcp_2.as_ref().and_then(|e| e.event_id.as_deref()),
            Some("msg-2")
        );
        // Exercise EventBridge missing external_id + legacy missing external_id / action.
        assert!(parse_aws_marketplace_event(&json!(42)).is_none());
        assert!(parse_aws_marketplace_event(&json!({
            "detail-type": "License Updated",
            "source": "aws.agreement-marketplace",
            "detail": {}
        }))
        .is_none());
        assert!(parse_aws_marketplace_event(&json!({
            "licenseArn": "arn:aws:license:1",
            "action": ""
        }))
        .is_none());
        assert!(parse_aws_marketplace_event(&json!({ "licenseArn": "" })).is_none());
        assert!(parse_gcp_pubsub_event(&json!({})).is_none());
        assert!(parse_gcp_pubsub_event(&json!(42)).is_none());
        assert!(parse_gcp_pubsub_event(&json!({ "message": {} })).is_none());
        assert!(parse_gcp_pubsub_event(&json!({ "message": { "data": "!!!" } })).is_none());
        assert!(parse_gcp_pubsub_event(&json!({
            "message": { "data": BASE64_STD.encode(b"not-json") }
        }))
        .is_none());
        assert!(parse_gcp_pubsub_event(&json!({
            "message": { "data": BASE64_STD.encode(b"[]") }
        }))
        .is_none());
        assert!(decode_base64_flex("!!!not-base64!!!").is_none());

        let vercel_raw = json!({
            "id": "v-1",
            "type": "marketplace.invoice.overdue",
            "payload": { "installationId": "icfg_1" }
        })
        .to_string();
        let vercel_ev = parse_vercel_webhook_event(vercel_raw.as_bytes());
        assert_eq!(vercel_ev.as_ref().map(|e| e.id.as_str()), Some("v-1"));
        assert_eq!(
            vercel_ev
                .as_ref()
                .and_then(|e| vercel_event_installation_id(&e.payload)),
            Some("icfg_1".to_string())
        );
        let cfg_payload = json!({
            "configuration": { "id": "icfg_nested" }
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert_eq!(
            vercel_event_installation_id(&cfg_payload),
            Some("icfg_nested".to_string())
        );
        assert!(parse_vercel_webhook_event(b"{}").is_none());
        assert!(parse_vercel_webhook_event(b"not-json").is_none());
        assert!(parse_vercel_webhook_event(b"[]").is_none());

        let _ = shutdown_tx.send(());
        let _ = srv.await;
        Ok(())
    }
}
