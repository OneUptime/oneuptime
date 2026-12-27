//! Self-hosted Kubernetes Marketplace usage reporting transport (`HttpSelfHostedUsageTransport`).

use super::*;
#[cfg(any(test, feature = "testkit"))]
use crate::marketplace_api::GoogleCloudEndpoints;
use crate::marketplace_api::{
    GOOGLE_CLOUD_RETRYABLE_CHECK_CODES, GOOGLE_CLOUD_RETRYABLE_STATUS_CODES,
};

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
#[cfg(any(test, feature = "testkit"))]
const GOOGLE_TOKEN_ORIGIN: &str = "https://oauth2.googleapis.com";
#[cfg(any(test, feature = "testkit"))]
const GOOGLE_SERVICE_CONTROL_ORIGIN: &str = "https://servicecontrol.googleapis.com";
#[cfg(any(test, feature = "testkit"))]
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
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_api_origin(mut self, origin: impl Into<String>) -> Self {
        self.api_origin = Some(origin.into().trim_end_matches('/').to_string());
        self.refresh_google_endpoints();
        self
    }

    /// Asks `origin` for credentials in place of the real service (tests): STS at
    /// `{origin}/`, the instance metadata service at
    /// `{origin}/metadata/identity/oauth2/token`, Google's at `{origin}/token`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_token_origin(mut self, origin: impl Into<String>) -> Self {
        self.token_origin = Some(origin.into().trim_end_matches('/').to_string());
        self.refresh_google_endpoints();
        self
    }

    #[cfg(any(test, feature = "testkit"))]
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
            } else if check_errors
                .iter()
                .all(|error| GOOGLE_CLOUD_RETRYABLE_CHECK_CODES.contains(&error.code.as_str()))
            {
                SelfHostedUsageOutcome::Retry { detail }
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
}
