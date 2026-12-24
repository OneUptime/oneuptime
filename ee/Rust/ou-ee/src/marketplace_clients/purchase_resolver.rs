//! Production Cloud Marketplace HTTP purchase resolver (`HttpMarketplacePurchaseResolver`).

use super::*;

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
            facts: MarketplacePurchaseFacts {
                external_customer_id: Some(customer),
                external_entitlement_id: read(
                    body.get("Metadata").and_then(|m| m.get("AgreementId")),
                ),
                ..MarketplacePurchaseFacts::default()
            },
            status: None,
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
        let subscription =
            resolved_azure_subscription(&body).ok_or(MarketplaceTokenRefusal::Failed)?;
        // Recorded as Microsoft has it (`resolveLandingToken`): its status, and its plan,
        // offer, quantity, tenant, purchaser and trial.
        Ok(ResolvedMarketplacePurchase {
            external_subscription_id: subscription.id.clone(),
            facts: azure_subscription_facts(&subscription),
            status: azure_subscription_status(&subscription.status),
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
                OidcVerifyError::Expired | OidcVerifyError::Invalid(_) => {
                    MarketplaceTokenRefusal::NotLive
                }
                OidcVerifyError::FetchFailed => MarketplaceTokenRefusal::Failed,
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

        // The procurement account is the purchase, and the buyer (`handleGoogleCloudSignup`).
        Ok(ResolvedMarketplacePurchase {
            external_subscription_id: account_id.to_string(),
            facts: MarketplacePurchaseFacts {
                external_customer_id: Some(account_id.to_string()),
                ..MarketplacePurchaseFacts::default()
            },
            status: None,
        })
    }
}

/// The subscription Microsoft's `resolve` answers (`AzureMarketplaceAPI.resolve`): its ID,
/// offer, plan and quantity at the top, and the full subscription inside, the same one with
/// more detail. `None` without an ID.
pub fn resolved_azure_subscription(body: &Value) -> Option<AzureSaasSubscription> {
    let mut merged = body
        .get("subscription")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for key in ["id", "offerId", "planId", "quantity"] {
        if let Some(outer) = body.get(key).filter(|value| !value.is_null()) {
            merged.insert(key.to_string(), outer.clone());
        }
    }
    if let Some(name) = body.get("subscriptionName") {
        merged.insert("subscriptionName".to_string(), name.clone());
    }
    AzureSaasApi::parse_subscription(&merged)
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
                None => Err(MarketplaceTokenRefusal::NotSold),
            },
            CloudMarketplaceKind::Azure => match &self.azure {
                Some(cfg) => self.resolve_azure(cfg, token).await,
                None => Err(MarketplaceTokenRefusal::NotSold),
            },
            CloudMarketplaceKind::GoogleCloud => match &self.gcp {
                Some(cfg) => self.resolve_gcp(cfg, token).await,
                None => Err(MarketplaceTokenRefusal::NotSold),
            },
            CloudMarketplaceKind::Vercel => Err(MarketplaceTokenRefusal::Failed),
        }
    }
}
