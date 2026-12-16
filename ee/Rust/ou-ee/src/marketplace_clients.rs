//! Production Cloud Marketplace HTTP purchase resolvers (AWS `ResolveCustomer`
//! with SigV4, Azure SaaS Fulfillment `resolve`, Google Cloud Procurement JWT +
//! account verification), RS256 OIDC JWKS verifier (Azure AD & GCP Pub/Sub), and
//! Pub/Sub / Vercel webhook event parsers (`#13902`).

use crate::marketplace::{
    CloudMarketplaceKind, MarketplacePurchaseResolver, MarketplaceTokenRefusal,
    ResolvedMarketplacePurchase, SelfHostedMarketplaceConfig, SelfHostedReportOutcome,
    SelfHostedUsageTransport, SELF_HOSTED_USAGE_DIMENSION,
};
use async_trait::async_trait;
use aws_lc_rs::signature::{RsaPublicKeyComponents, RSA_PKCS1_2048_8192_SHA256};
use aws_lc_rs::{digest, hmac};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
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

/// Default Azure AKS IMDS managed-identity token URL.
pub const AZURE_IMDS_TOKEN_URL: &str = "http://169.254.169.254/metadata/identity/oauth2/token";

/// Default Google Cloud Marketplace signup token issuer.
pub const GOOGLE_CLOUD_SIGNUP_TOKEN_ISSUER: &str =
    "https://www.googleapis.com/robot/v1/metadata/x509/cloud-commerce-partner@system.gserviceaccount.com";

/// Default Google Cloud Marketplace signup JWKS URL (built in, matching Node).
pub const GOOGLE_CLOUD_SIGNUP_JWKS_URL: &str =
    "https://www.googleapis.com/robot/v1/metadata/jwk/cloud-commerce-partner@system.gserviceaccount.com";

/// Default Google OIDC JWKS URL for Pub/Sub push tokens.
pub const GOOGLE_OIDC_JWKS_URL: &str = "https://www.googleapis.com/oauth2/v3/certs";

/// Default Google Service Control API base URL.
pub const GOOGLE_SERVICE_CONTROL_BASE_URL: &str = "https://servicecontrol.googleapis.com/v1";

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
// Self-Hosted Kubernetes Marketplace HTTP Reporters (AWS / Azure / GCP)
// ============================================================================

/// Production [`SelfHostedUsageTransport`] implementing AWS Marketplace `MeterUsage`,
/// Azure AKS `batchUsageEvent` (via IMDS), and Google Cloud Service Control `:report`.
pub struct HttpSelfHostedUsageTransport {
    client: Client,
    config: SelfHostedMarketplaceConfig,
    endpoint_override: Option<String>,
    token_url_override: Option<String>,
    aws_access_key: Option<String>,
    aws_secret_key: Option<String>,
    gcp_access_token_override: Option<String>,
}

impl fmt::Debug for HttpSelfHostedUsageTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpSelfHostedUsageTransport")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl HttpSelfHostedUsageTransport {
    /// Builds a production transport from `config` and environment (`env`).
    pub fn from_env(config: SelfHostedMarketplaceConfig, env: &EnvSource) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default();
        Self {
            client,
            config,
            endpoint_override: None,
            token_url_override: None,
            aws_access_key: env.get_non_empty("AWS_ACCESS_KEY_ID"),
            aws_secret_key: env.get_non_empty("AWS_SECRET_ACCESS_KEY"),
            gcp_access_token_override: None,
        }
    }

    /// Overrides the outbound cloud metering endpoint URL (for tests).
    pub fn with_endpoint_override(mut self, url: impl Into<String>) -> Self {
        self.endpoint_override = Some(url.into());
        self
    }

    /// Overrides the cloud metadata / OAuth token URL (for tests).
    pub fn with_token_url_override(mut self, url: impl Into<String>) -> Self {
        self.token_url_override = Some(url.into());
        self
    }

    /// Overrides the GCP bearer access token directly (for tests).
    pub fn with_gcp_access_token(mut self, token: impl Into<String>) -> Self {
        self.gcp_access_token_override = Some(token.into());
        self
    }

    fn resolved_aws_endpoint(&self, region: &str) -> String {
        match &self.endpoint_override {
            Some(u) => u.clone(),
            None => format!("https://metering.marketplace.{region}.amazonaws.com"),
        }
    }

    fn resolved_azure_imds_url(&self, client_id: &str) -> String {
        match &self.token_url_override {
            Some(u) => u.clone(),
            None => format!(
                "{AZURE_IMDS_TOKEN_URL}?api-version=2018-02-01&resource={AZURE_MARKETPLACE_METERING_RESOURCE}&client_id={client_id}"
            ),
        }
    }

    fn resolved_azure_usage_endpoint(&self) -> String {
        match &self.endpoint_override {
            Some(u) => u.clone(),
            None => format!("{AZURE_SAAS_API_BASE_URL}/batchUsageEvent?api-version=2018-08-31"),
        }
    }

    fn resolved_gcp_endpoint(&self, service_name: &str) -> String {
        match &self.endpoint_override {
            Some(u) => u.clone(),
            None => format!("{GOOGLE_SERVICE_CONTROL_BASE_URL}/services/{service_name}:report"),
        }
    }

    fn host_header_for_url(parsed_url: &Url) -> Option<String> {
        match (parsed_url.host_str(), parsed_url.port()) {
            (Some(h), Some(p)) => Some(format!("{h}:{p}")),
            (Some(h), None) => Some(h.to_string()),
            _ => None,
        }
    }

    async fn report_aws(
        &self,
        product_code: &str,
        region: &str,
        web_identity_token_file: &str,
        hour: DateTime<Utc>,
        user_count: u64,
    ) -> SelfHostedReportOutcome {
        let Ok(token_raw) = std::fs::read_to_string(web_identity_token_file) else {
            return SelfHostedReportOutcome::TransientError;
        };
        if token_raw.trim().is_empty() {
            return SelfHostedReportOutcome::TransientError;
        }
        let endpoint = self.resolved_aws_endpoint(region);
        let Ok(parsed_url) = Url::parse(&endpoint) else {
            return SelfHostedReportOutcome::TransientError;
        };
        let Some(host) = Self::host_header_for_url(&parsed_url) else {
            return SelfHostedReportOutcome::TransientError;
        };
        let payload = serde_json::json!({
            "ProductCode": product_code,
            "Timestamp": hour.timestamp(),
            "UsageDimension": SELF_HOSTED_USAGE_DIMENSION,
            "UsageQuantity": user_count,
            "ClientToken": format!("ou-{}-{}", product_code, hour.timestamp()),
        })
        .to_string();
        let content_type = "application/x-amz-json-1.1";
        let target = "AWSMPMeteringService.MeterUsage";
        let ak = self.aws_access_key.as_deref().unwrap_or("irsa");
        let sk = self.aws_secret_key.as_deref().unwrap_or(token_raw.trim());
        let (amz_date, auth) = sign_aws_sigv4_headers(
            ak,
            sk,
            &host,
            target,
            content_type,
            payload.as_bytes(),
            Utc::now(),
        );
        let Ok(resp) = self
            .client
            .post(&endpoint)
            .header("content-type", content_type)
            .header("x-amz-target", target)
            .header("x-amz-date", amz_date)
            .header("authorization", auth)
            .body(payload)
            .send()
            .await
        else {
            return SelfHostedReportOutcome::TransientError;
        };
        if resp.status().is_success() {
            return SelfHostedReportOutcome::Accepted;
        }
        let body = resp.json::<Value>().await.unwrap_or_default();
        let err_type = body
            .get("__type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if err_type.contains("CustomerNotEntitled") {
            SelfHostedReportOutcome::Refused
        } else {
            SelfHostedReportOutcome::TransientError
        }
    }

    async fn report_azure(
        &self,
        resource_id: &str,
        plan_id: &str,
        client_id: &str,
        hour: DateTime<Utc>,
        user_count: u64,
    ) -> SelfHostedReportOutcome {
        let imds_url = self.resolved_azure_imds_url(client_id);
        let Ok(tok_resp) = self
            .client
            .get(&imds_url)
            .header("Metadata", "true")
            .send()
            .await
        else {
            return SelfHostedReportOutcome::TransientError;
        };
        if !tok_resp.status().is_success() {
            return SelfHostedReportOutcome::TransientError;
        }
        let Ok(tok_body) = tok_resp.json::<Value>().await else {
            return SelfHostedReportOutcome::TransientError;
        };
        let Some(access_token) = tok_body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return SelfHostedReportOutcome::TransientError;
        };
        let endpoint = self.resolved_azure_usage_endpoint();
        let body = serde_json::json!({
            "request": [{
                "resourceUri": resource_id,
                "planId": plan_id,
                "dimension": SELF_HOSTED_USAGE_DIMENSION,
                "quantity": user_count,
                "effectiveStartTime": hour.to_rfc3339_opts(SecondsFormat::Secs, true),
            }]
        });
        let Ok(resp) = self
            .client
            .post(&endpoint)
            .bearer_auth(access_token)
            .json(&body)
            .send()
            .await
        else {
            return SelfHostedReportOutcome::TransientError;
        };
        if !resp.status().is_success() {
            return SelfHostedReportOutcome::TransientError;
        }
        let Ok(resp_json) = resp.json::<Value>().await else {
            return SelfHostedReportOutcome::TransientError;
        };
        let item_status = resp_json
            .get("result")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|r| r.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("");
        match item_status {
            "Accepted" | "Duplicate" => SelfHostedReportOutcome::Accepted,
            "ResourceNotActive" | "ResourceNotFound" => SelfHostedReportOutcome::Refused,
            _ => SelfHostedReportOutcome::TransientError,
        }
    }

    async fn report_gcp(
        &self,
        service_name: &str,
        consumer_id: &str,
        hour: DateTime<Utc>,
        user_count: u64,
    ) -> SelfHostedReportOutcome {
        let access_token = if let Some(ref tok) = self.gcp_access_token_override {
            tok.clone()
        } else if let Some(ref token_url) = self.token_url_override {
            let Ok(resp) = self.client.post(token_url).send().await else {
                return SelfHostedReportOutcome::TransientError;
            };
            let Ok(val) = resp.json::<Value>().await else {
                return SelfHostedReportOutcome::TransientError;
            };
            let Some(t) = val
                .get("access_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return SelfHostedReportOutcome::TransientError;
            };
            t.to_string()
        } else {
            return SelfHostedReportOutcome::TransientError;
        };

        let endpoint = self.resolved_gcp_endpoint(service_name);
        let start_iso = hour.to_rfc3339_opts(SecondsFormat::Secs, true);
        let end_iso = (hour + ChronoDuration::hours(1)).to_rfc3339_opts(SecondsFormat::Secs, true);
        let metric_name = format!("{service_name}/{SELF_HOSTED_USAGE_DIMENSION}");
        let body = serde_json::json!({
            "operations": [{
                "operationId": format!("ou-{}-{}", consumer_id, hour.timestamp()),
                "operationName": "oneuptime.usage.report",
                "consumerId": consumer_id,
                "startTime": start_iso,
                "endTime": end_iso,
                "metricValueSets": [{
                    "metricName": metric_name,
                    "metricValues": [{
                        "int64Value": user_count.to_string(),
                        "startTime": start_iso,
                        "endTime": end_iso,
                    }]
                }]
            }]
        });
        let Ok(resp) = self
            .client
            .post(&endpoint)
            .bearer_auth(&access_token)
            .json(&body)
            .send()
            .await
        else {
            return SelfHostedReportOutcome::TransientError;
        };
        if !resp.status().is_success() {
            return SelfHostedReportOutcome::TransientError;
        }
        let resp_json = resp.json::<Value>().await.unwrap_or_default();
        let errors = resp_json.get("reportErrors").and_then(Value::as_array);
        let Some(errors) = errors.filter(|e| !e.is_empty()) else {
            return SelfHostedReportOutcome::Accepted;
        };
        let is_refused = errors.iter().any(|err| {
            let code = err
                .get("status")
                .and_then(|s| s.get("code"))
                .and_then(Value::as_i64);
            let msg = err
                .get("status")
                .and_then(|s| s.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("");
            code == Some(7)
                || msg.contains("SERVICE_NOT_ACTIVATED")
                || msg.contains("BILLING_DISABLED")
                || msg.contains("PROJECT_DELETED")
        });
        if is_refused {
            SelfHostedReportOutcome::Refused
        } else {
            SelfHostedReportOutcome::TransientError
        }
    }
}

/// Azure Marketplace metering service resource ID (`AzureKubernetesAppMeteringAPI.ts`).
pub const AZURE_MARKETPLACE_METERING_RESOURCE: &str = AZURE_MARKETPLACE_API_RESOURCE_ID;

#[async_trait]
impl SelfHostedUsageTransport for HttpSelfHostedUsageTransport {
    async fn report_usage(&self, hour: DateTime<Utc>, user_count: u64) -> SelfHostedReportOutcome {
        match &self.config {
            SelfHostedMarketplaceConfig::Aws {
                product_code,
                region,
                web_identity_token_file,
            } => {
                self.report_aws(
                    product_code,
                    region,
                    web_identity_token_file,
                    hour,
                    user_count,
                )
                .await
            }
            SelfHostedMarketplaceConfig::Azure {
                resource_id,
                plan_id,
                client_id,
            } => {
                self.report_azure(resource_id, plan_id, client_id, hour, user_count)
                    .await
            }
            SelfHostedMarketplaceConfig::GoogleCloud {
                service_name,
                consumer_id,
                ..
            } => {
                self.report_gcp(service_name, consumer_id, hour, user_count)
                    .await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::{get, patch, post};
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

    #[tokio::test]
    async fn self_hosted_http_transports_and_azure_confirm_cover_all_outcomes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/aws-ok",
                post(|| async { (StatusCode::OK, Json(json!({"MeteringRecordId": "m-1"}))) }),
            )
            .route(
                "/aws-refused",
                post(|| async {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"__type": "CustomerNotEntitledException"})),
                    )
                }),
            )
            .route(
                "/aws-500",
                post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({}))) }),
            )
            .route(
                "/imds-ok",
                get(|| async { (StatusCode::OK, Json(json!({"access_token": "tok-az"}))) }),
            )
            .route(
                "/imds-empty",
                get(|| async { (StatusCode::OK, Json(json!({}))) }),
            )
            .route(
                "/imds-fail",
                get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/imds-bad-json",
                get(|| async { (StatusCode::OK, "not-json") }),
            )
            .route(
                "/az-accepted",
                post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({"result": [{"status": "Accepted"}]})),
                    )
                }),
            )
            .route(
                "/az-refused",
                post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({"result": [{"status": "ResourceNotActive"}]})),
                    )
                }),
            )
            .route(
                "/az-error",
                post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({"result": [{"status": "Error"}]})),
                    )
                }),
            )
            .route(
                "/az-bad-json",
                post(|| async { (StatusCode::OK, "not-json") }),
            )
            .route(
                "/az-500",
                post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/gcp-tok-ok",
                post(|| async { (StatusCode::OK, Json(json!({"access_token": "tok-gcp"}))) }),
            )
            .route(
                "/gcp-tok-empty",
                post(|| async { (StatusCode::OK, Json(json!({}))) }),
            )
            .route(
                "/gcp-ok",
                post(|| async { (StatusCode::OK, Json(json!({}))) }),
            )
            .route(
                "/gcp-refused",
                post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({"reportErrors": [{"status": {"code": 7, "message": "SERVICE_NOT_ACTIVATED"}}]})),
                    )
                }),
            )
            .route(
                "/gcp-transient",
                post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({"reportErrors": [{"status": {"code": 14, "message": "UNAVAILABLE"}}]})),
                    )
                }),
            )
            .route(
                "/gcp-500",
                post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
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

        let now = Utc::now();
        let token_file = tempfile::NamedTempFile::new()?;
        std::fs::write(token_file.path(), "irsa-jwt")?;
        let empty_file = tempfile::NamedTempFile::new()?;
        std::fs::write(empty_file.path(), "   ")?;

        // Default endpoint resolution & host-header helpers (including portless https URL).
        let aws_default = HttpSelfHostedUsageTransport::from_env(
            SelfHostedMarketplaceConfig::Aws {
                product_code: "pc-1".to_string(),
                region: "us-east-1".to_string(),
                web_identity_token_file: token_file.path().to_string_lossy().into_owned(),
            },
            &EnvSource::new(),
        );
        assert_eq!(
            aws_default.resolved_aws_endpoint("us-east-1"),
            "https://metering.marketplace.us-east-1.amazonaws.com"
        );
        assert!(aws_default
            .resolved_azure_imds_url("cid-1")
            .contains("client_id=cid-1"));
        assert!(aws_default
            .resolved_azure_usage_endpoint()
            .contains("/batchUsageEvent"));
        assert!(aws_default
            .resolved_gcp_endpoint("svc-1")
            .ends_with("/services/svc-1:report"));
        assert_eq!(
            HttpSelfHostedUsageTransport::host_header_for_url(&Url::parse("https://example.com")?),
            Some("example.com".to_string())
        );

        // AWS outcomes
        let aws_cfg = SelfHostedMarketplaceConfig::Aws {
            product_code: "pc-1".to_string(),
            region: "us-east-1".to_string(),
            web_identity_token_file: token_file.path().to_string_lossy().into_owned(),
        };
        let t_aws_ok = HttpSelfHostedUsageTransport::from_env(aws_cfg.clone(), &EnvSource::new())
            .with_endpoint_override(format!("http://{addr}/aws-ok"));
        assert!(format!("{t_aws_ok:?}").contains("HttpSelfHostedUsageTransport"));
        assert_eq!(
            t_aws_ok.report_usage(now, 5).await,
            SelfHostedReportOutcome::Accepted
        );
        let t_aws_ref = HttpSelfHostedUsageTransport::from_env(aws_cfg.clone(), &EnvSource::new())
            .with_endpoint_override(format!("http://{addr}/aws-refused"));
        assert_eq!(
            t_aws_ref.report_usage(now, 5).await,
            SelfHostedReportOutcome::Refused
        );
        let t_aws_500 = HttpSelfHostedUsageTransport::from_env(aws_cfg.clone(), &EnvSource::new())
            .with_endpoint_override(format!("http://{addr}/aws-500"));
        assert_eq!(
            t_aws_500.report_usage(now, 5).await,
            SelfHostedReportOutcome::TransientError
        );
        let t_aws_bad_url =
            HttpSelfHostedUsageTransport::from_env(aws_cfg.clone(), &EnvSource::new())
                .with_endpoint_override("not-a-url");
        assert_eq!(
            t_aws_bad_url.report_usage(now, 5).await,
            SelfHostedReportOutcome::TransientError
        );
        let t_aws_no_host = HttpSelfHostedUsageTransport::from_env(aws_cfg, &EnvSource::new())
            .with_endpoint_override("mailto:a@b.c");
        assert_eq!(
            t_aws_no_host.report_usage(now, 5).await,
            SelfHostedReportOutcome::TransientError
        );
        let t_aws_unreachable = HttpSelfHostedUsageTransport::from_env(
            SelfHostedMarketplaceConfig::Aws {
                product_code: "pc-1".to_string(),
                region: "us-east-1".to_string(),
                web_identity_token_file: token_file.path().to_string_lossy().into_owned(),
            },
            &EnvSource::new(),
        )
        .with_endpoint_override("http://127.0.0.1:1/aws");
        assert_eq!(
            t_aws_unreachable.report_usage(now, 5).await,
            SelfHostedReportOutcome::TransientError
        );
        let t_aws_missing_file = HttpSelfHostedUsageTransport::from_env(
            SelfHostedMarketplaceConfig::Aws {
                product_code: "pc-1".to_string(),
                region: "us-east-1".to_string(),
                web_identity_token_file: "/nonexistent/irsa/token".to_string(),
            },
            &EnvSource::new(),
        );
        assert_eq!(
            t_aws_missing_file.report_usage(now, 5).await,
            SelfHostedReportOutcome::TransientError
        );
        let t_aws_empty_file = HttpSelfHostedUsageTransport::from_env(
            SelfHostedMarketplaceConfig::Aws {
                product_code: "pc-1".to_string(),
                region: "us-east-1".to_string(),
                web_identity_token_file: empty_file.path().to_string_lossy().into_owned(),
            },
            &EnvSource::new(),
        );
        assert_eq!(
            t_aws_empty_file.report_usage(now, 5).await,
            SelfHostedReportOutcome::TransientError
        );

        // Azure outcomes
        let az_cfg = SelfHostedMarketplaceConfig::Azure {
            resource_id: "/subscriptions/1/res".to_string(),
            plan_id: "plan-1".to_string(),
            client_id: "cid-1".to_string(),
        };
        for (imds, ep, expected) in [
            (
                format!("http://{addr}/imds-ok"),
                format!("http://{addr}/az-accepted"),
                SelfHostedReportOutcome::Accepted,
            ),
            (
                format!("http://{addr}/imds-ok"),
                format!("http://{addr}/az-refused"),
                SelfHostedReportOutcome::Refused,
            ),
            (
                format!("http://{addr}/imds-ok"),
                format!("http://{addr}/az-error"),
                SelfHostedReportOutcome::TransientError,
            ),
            (
                format!("http://{addr}/imds-ok"),
                format!("http://{addr}/az-bad-json"),
                SelfHostedReportOutcome::TransientError,
            ),
            (
                format!("http://{addr}/imds-ok"),
                format!("http://{addr}/az-500"),
                SelfHostedReportOutcome::TransientError,
            ),
            (
                format!("http://{addr}/imds-ok"),
                "http://127.0.0.1:1/az".to_string(),
                SelfHostedReportOutcome::TransientError,
            ),
            (
                format!("http://{addr}/imds-empty"),
                format!("http://{addr}/az-accepted"),
                SelfHostedReportOutcome::TransientError,
            ),
            (
                format!("http://{addr}/imds-fail"),
                format!("http://{addr}/az-accepted"),
                SelfHostedReportOutcome::TransientError,
            ),
            (
                format!("http://{addr}/imds-bad-json"),
                format!("http://{addr}/az-accepted"),
                SelfHostedReportOutcome::TransientError,
            ),
            (
                "http://127.0.0.1:1/imds".to_string(),
                format!("http://{addr}/az-accepted"),
                SelfHostedReportOutcome::TransientError,
            ),
        ] {
            let t = HttpSelfHostedUsageTransport::from_env(az_cfg.clone(), &EnvSource::new())
                .with_token_url_override(imds)
                .with_endpoint_override(ep);
            assert_eq!(t.report_usage(now, 3).await, expected);
        }

        // GCP outcomes
        let gcp_cfg = SelfHostedMarketplaceConfig::GoogleCloud {
            service_name: "svc.example".to_string(),
            consumer_id: "project_number:123".to_string(),
            reporting_key: "{}".to_string(),
            entitlement_id: None,
        };
        let t_gcp_ok = HttpSelfHostedUsageTransport::from_env(gcp_cfg.clone(), &EnvSource::new())
            .with_gcp_access_token("direct-tok")
            .with_endpoint_override(format!("http://{addr}/gcp-ok"));
        assert_eq!(
            t_gcp_ok.report_usage(now, 4).await,
            SelfHostedReportOutcome::Accepted
        );
        let t_gcp_ref = HttpSelfHostedUsageTransport::from_env(gcp_cfg.clone(), &EnvSource::new())
            .with_token_url_override(format!("http://{addr}/gcp-tok-ok"))
            .with_endpoint_override(format!("http://{addr}/gcp-refused"));
        assert_eq!(
            t_gcp_ref.report_usage(now, 4).await,
            SelfHostedReportOutcome::Refused
        );
        for (tok_url, ep) in [
            (
                Some(format!("http://{addr}/gcp-tok-ok")),
                format!("http://{addr}/gcp-transient"),
            ),
            (
                Some(format!("http://{addr}/gcp-tok-ok")),
                format!("http://{addr}/gcp-500"),
            ),
            (
                Some(format!("http://{addr}/gcp-tok-ok")),
                "http://127.0.0.1:1/gcp".to_string(),
            ),
            (
                Some(format!("http://{addr}/oauth/token-bad")),
                format!("http://{addr}/gcp-ok"),
            ),
            (
                Some(format!("http://{addr}/gcp-tok-empty")),
                format!("http://{addr}/gcp-ok"),
            ),
            (
                Some("http://127.0.0.1:1/tok".to_string()),
                format!("http://{addr}/gcp-ok"),
            ),
            (None, format!("http://{addr}/gcp-ok")),
        ] {
            let mut t = HttpSelfHostedUsageTransport::from_env(gcp_cfg.clone(), &EnvSource::new())
                .with_endpoint_override(ep);
            if let Some(u) = tok_url {
                t = t.with_token_url_override(u);
            }
            assert_eq!(
                t.report_usage(now, 4).await,
                SelfHostedReportOutcome::TransientError
            );
        }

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
