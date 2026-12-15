//! Production Cloud Marketplace HTTP purchase resolvers (AWS `ResolveCustomer`
//! with SigV4, Azure SaaS Fulfillment `resolve`, Google Cloud Procurement JWT +
//! account verification), RS256 OIDC JWKS verifier (Azure AD & GCP Pub/Sub), and
//! Pub/Sub / Vercel webhook event parsers (`#13902`).

use crate::marketplace::{
    CloudMarketplaceKind, MarketplacePurchaseResolver, MarketplaceTokenRefusal,
    ResolvedMarketplacePurchase,
};
use async_trait::async_trait;
use aws_lc_rs::signature::{RsaPublicKeyComponents, RSA_PKCS1_2048_8192_SHA256};
use aws_lc_rs::{digest, hmac};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use parking_lot::RwLock;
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

/// Default Google OIDC JWKS URL for Pub/Sub push tokens.
pub const GOOGLE_OIDC_JWKS_URL: &str = "https://www.googleapis.com/oauth2/v3/certs";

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
            .unwrap_or_else(|_| Client::new());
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
            .unwrap_or_else(|_| Client::new());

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

        let gcp_jwks = env.get_non_empty("GOOGLE_CLOUD_MARKETPLACE_JWKS_URL");
        let gcp_aud = env
            .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_SIGNUP_AUDIENCE")
            .or_else(|| env.get_non_empty("HOST"));
        let gcp = match (gcp_jwks, gcp_aud) {
            (Some(jwks_url), Some(audience)) => Some(GcpResolverConfig {
                audience,
                issuer: env
                    .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_SIGNUP_ISSUER")
                    .unwrap_or_else(|| GOOGLE_CLOUD_SIGNUP_TOKEN_ISSUER.to_string()),
                jwks_url,
                provider_id: env.get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID"),
                procurement_base_url: env
                    .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PROCUREMENT_BASE_URL"),
                access_token: env.get_non_empty("GOOGLE_CLOUD_MARKETPLACE_ACCESS_TOKEN"),
            }),
            _ => None,
        };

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
        let external_id = body
            .get("LicenseArn")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                body.get("Metadata")
                    .and_then(|m| m.get("AgreementId"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                body.get("CustomerAWSAccountId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
            .ok_or(MarketplaceTokenRefusal::Failed)?;
        Ok(ResolvedMarketplacePurchase {
            external_subscription_id: external_id.to_string(),
        })
    }

    async fn resolve_azure(
        &self,
        cfg: &AzureResolverConfig,
        token: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal> {
        let token_resp = self
            .client
            .post(&cfg.token_url)
            .form(&[
                ("grant_type", "client_credentials"),
                ("client_id", cfg.client_id.as_str()),
                ("client_secret", cfg.client_secret.as_str()),
                ("resource", AZURE_MARKETPLACE_API_RESOURCE_ID),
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
        let access_token = token_body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or(MarketplaceTokenRefusal::Failed)?;

        let resolve_url = format!(
            "{}/saas/subscriptions/resolve?api-version=2018-08-31",
            cfg.api_base_url.trim_end_matches('/')
        );
        let resp = self
            .client
            .post(resolve_url)
            .bearer_auth(access_token)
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
        Ok(ResolvedMarketplacePurchase {
            external_subscription_id: sub_id.to_string(),
        })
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

        Ok(ResolvedMarketplacePurchase {
            external_subscription_id: account_id.to_string(),
        })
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
