//! Cloud Marketplaces (AWS, Azure, Google Cloud, Vercel Provider API + SSO)
//! and Self-Hosted Kubernetes Marketplaces (EKS, AKS, GKE) with crash-safe
//! claim-before-send hourly usage reporting and 72h+30d license classification (`#13754`).

use crate::cloud_marketplace_adapters::{MarketplacePurchaseFacts, PurchaseStatus};
use crate::license::{
    EnterpriseFeature, LicenseSnapshot, LicenseStatus, LicenseTokenSource, LicenseVerification,
    GRACE_PERIOD_DAYS, LICENSE_SNAPSHOT_REUSE_MS,
};
use async_trait::async_trait;
use aws_lc_rs::{digest, hmac};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{AppendHeaders, Html, IntoResponse, Response};
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Timelike, Utc};
use ou_app::licensing::EnterpriseMarketplaceBillingState;
use ou_auth::crypto_tokens::BuiltCookie;
use ou_auth::HttpProtocol;
use ou_config::EnvSource;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Duration;
use subtle::ConstantTimeEq;
use thiserror::Error;

pub use crate::marketplace_api::*;
pub use crate::marketplace_clients::*;
pub use crate::pg_marketplace::*;
pub use crate::self_hosted_billing::*;

/// Compiled-in allowlist of AWS EKS self-hosted Marketplace product codes
/// (buyers cannot substitute an arbitrary product code via env vars).
pub const AWS_SELF_HOSTED_PRODUCT_CODES: &[&str] = &["c8qvytt92i74r7bhzi6nxunsi"];

/// Self-hosted usage dimension name used in GCP metric `${serviceName}/users`.
pub const SELF_HOSTED_USAGE_DIMENSION: &str = "users";

/// Self-hosted marketplace license renewal window (`72` hours from `verified_at`).
pub const MARKETPLACE_LICENSE_RENEWAL_HOURS: i64 = 72;

/// Valkey lock key for the self-hosted hourly marketplace usage job (`10m` TTL).
pub const SELF_HOSTED_USAGE_LOCK_KEY: &str = "EnterpriseMarketplace:enterprise-marketplace-usage";

/// Valkey lock TTL (`10` minutes).
pub const SELF_HOSTED_USAGE_LOCK_TTL: Duration = Duration::from_secs(600);

/// The cookie the buyer's browser carries the claim token of their purchase in
/// (`MarketplaceClaimToken.CLAIM_COOKIE_NAME`). Whoever holds the token can attach the purchase
/// to a project of theirs, so it is never put in a URL and no script can read it.
pub const MARKETPLACE_CLAIM_COOKIE: &str = "oneuptime-marketplace-purchase";

/// Where the claim token is sent: to the marketplace API, the only one that reads it. Signing
/// in takes away every cookie it is sent, and so leaves this one.
const MARKETPLACE_CLAIM_COOKIE_PATH: &str = "/api/marketplace";

/// The cookie the Dashboard looks for after a sign-in, to bring a buyer whose purchase still
/// waits back to `/accounts/marketplace` (`MARKETPLACE_PURCHASE_PENDING_COOKIE_NAME`).
pub const MARKETPLACE_PURCHASE_PENDING_COOKIE: &str = "oneuptime-marketplace-purchase-pending";

/// Where that marker is sent, and which pages can read it: the Dashboard's.
const MARKETPLACE_PURCHASE_PENDING_COOKIE_PATH: &str = "/dashboard";

/// How long a buyer's claim on a purchase answers (`MARKETPLACE_PURCHASE_TTL_IN_HOURS`).
pub const MARKETPLACE_PURCHASE_TTL_HOURS: i64 = 24;

/// The header the EventBridge API destination sends the AWS events secret in
/// (`AWS_EVENTS_SECRET_HEADER`; the operator configures it by this name).
pub const AWS_EVENTS_SECRET_HEADER: &str = "x-oneuptime-marketplace-secret";

/// Cloud marketplace worker jobs.
pub const CLOUD_MARKETPLACE_JOBS: &[(&str, &str)] = &[
    ("SyncMarketplacePurchases", "cron"),
    ("ReportMarketplaceUsage", "cron"),
    ("BillVercelMarketplace", "cron"),
];

/// Self-hosted marketplace worker job.
pub const SELF_HOSTED_MARKETPLACE_JOB: (&str, &str) = ("EnterpriseMarketplace:ReportUsage", "cron");

/// Who reads a project's marketplace usage: Project Owner, Project Admin, Manage Billing
/// and the three billing roles (`PROJECT_USAGE_READ_PERMISSIONS`, `ProjectBilling.ts`).
pub const PROJECT_USAGE_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ManageProjectBilling",
    "BillingAdmin",
    "BillingMember",
    "BillingViewer",
];

/// Errors raised by Cloud or Self-Hosted marketplace adapters and endpoints.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum MarketplaceError {
    /// Invalid or unconfigured marketplace environment.
    #[error("marketplace configuration error: {0}")]
    Configuration(String),
    /// Non-retryable upstream API rejection (webhooks return `200 { received: true }`).
    #[error("non-retryable marketplace API error: {0}")]
    ApiRejected(String),
    /// Transient upstream outage (webhooks return `503 { message: "Please retry." }`).
    #[error("transient marketplace error: {0}")]
    Transient(String),
    /// Unauthorized webhook or provider API caller.
    #[error("unauthorized: {0}")]
    Unauthorized(String),
}

// ============================================================================
// Cloud Marketplace Core Contract & Filing-Hour Arithmetic
// ============================================================================

/// Cloud marketplace platform identifier (`Common/Types/Marketplace/CloudMarketplace.ts`).
/// Serializes to Node's exact database values (`AWS`, `Azure`, `GoogleCloud`, `Vercel`)
/// while accepting legacy lowercase/kebab spellings on deserialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CloudMarketplaceKind {
    /// AWS Marketplace.
    #[serde(rename = "AWS", alias = "aws")]
    Aws,
    /// Microsoft Azure Marketplace.
    #[serde(rename = "Azure", alias = "azure")]
    Azure,
    /// Google Cloud Marketplace.
    #[serde(rename = "GoogleCloud", alias = "google-cloud", alias = "googlecloud")]
    GoogleCloud,
    /// Vercel Marketplace.
    #[serde(rename = "Vercel", alias = "vercel")]
    Vercel,
}

impl CloudMarketplaceKind {
    /// Returns the exact database/API string stored by Node (`CloudMarketplace.ts`).
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Aws => "AWS",
            Self::Azure => "Azure",
            Self::GoogleCloud => "GoogleCloud",
            Self::Vercel => "Vercel",
        }
    }

    /// The marketplace `value` names exactly, as Node stores it
    /// (`CloudMarketplaceUtil.isCloudMarketplace`).
    pub fn from_db_str(value: &str) -> Option<Self> {
        [Self::Aws, Self::Azure, Self::GoogleCloud, Self::Vercel]
            .into_iter()
            .find(|kind| kind.as_db_str() == value)
    }

    /// Returns the human-readable marketplace name (`CloudMarketplaceUtil.getDisplayName`).
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Aws => "AWS Marketplace",
            Self::Azure => "Microsoft Marketplace",
            Self::GoogleCloud => "Google Cloud Marketplace",
            Self::Vercel => "Vercel Marketplace",
        }
    }

    /// Returns `true` when the marketplace accepts at most one usage report per UTC hour
    /// (`true` for AWS and Azure, `false` for Google Cloud).
    pub fn keeps_one_report_per_hour(self) -> bool {
        matches!(self, Self::Aws | Self::Azure)
    }
}

/// Computes the canonical UTC filing hour for a usage period ending at `period_end`:
/// `filing_time = period_end - 60s`, truncated to UTC hour start.
pub fn marketplace_usage_hour(period_end: DateTime<Utc>) -> DateTime<Utc> {
    let adjusted = period_end - ChronoDuration::seconds(60);
    adjusted
        .with_minute(0)
        .and_then(|dt| dt.with_second(0))
        .and_then(|dt| dt.with_nanosecond(0))
        .unwrap_or(adjusted)
}

/// Constant-time shared-secret check (AWS events secret, inbound bearer tokens). It
/// compares the SHA-256 digests of both, which are always 32 bytes, so the time it
/// takes does not even tell the secret's length (`isEventsSecretValid`). With no secret
/// configured, or none presented, nothing matches.
pub fn constant_time_secret_eq(presented: &str, expected: &str) -> bool {
    if expected.is_empty() || presented.is_empty() {
        return false;
    }
    let presented = digest::digest(&digest::SHA256, presented.as_bytes());
    let expected = digest::digest(&digest::SHA256, expected.as_bytes());
    bool::from(presented.as_ref().ct_eq(expected.as_ref()))
}

/// Verifies Vercel's `x-vercel-signature` header, the HMAC-SHA1 of the raw body in hex
/// (either case, surrounding whitespace ignored) keyed with the integration's client
/// secret, in constant time (`VercelSignature.isValid`).
pub fn verify_vercel_webhook_signature(raw_body: &[u8], presented_hex: &str, secret: &str) -> bool {
    if secret.is_empty() {
        return false;
    }
    let Ok(decoded) = hex::decode(presented_hex.trim()) else {
        return false;
    };
    let expected = vercel_signature(raw_body, secret);
    decoded.len() == expected.as_ref().len() && bool::from(decoded.ct_eq(expected.as_ref()))
}

/// Computes Vercel's webhook signature of `raw_body`: HMAC-SHA1, lowercase hex
/// (`VercelSignature.sign`). Never fails.
pub fn sign_vercel_webhook_payload(
    raw_body: &[u8],
    secret: &str,
) -> Result<String, MarketplaceError> {
    Ok(hex::encode(vercel_signature(raw_body, secret)))
}

/// HMAC-SHA1 is what Vercel signs with; it is not a choice made here.
fn vercel_signature(raw_body: &[u8], secret: &str) -> hmac::Tag {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret.as_bytes());
    hmac::sign(&key, raw_body)
}

// ============================================================================
// Self-Hosted Kubernetes Marketplace Settings & License
// ============================================================================

/// Supported self-hosted Kubernetes marketplaces (Vercel explicitly excluded!).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SelfHostedMarketplaceKind {
    /// AWS EKS Marketplace (IRSA web-identity only, compiled-in product code allowlist).
    Aws,
    /// Microsoft Azure AKS Marketplace.
    Azure,
    /// Google Cloud GKE Marketplace.
    GoogleCloud,
}

/// Complete self-hosted Kubernetes marketplace settings (`SelfHostedMarketplaceSettings`).
#[derive(Clone, PartialEq, Eq)]
pub enum SelfHostedMarketplaceConfig {
    /// AWS EKS configuration.
    Aws {
        /// Product code validated against `AWS_SELF_HOSTED_PRODUCT_CODES`.
        product_code: String,
        /// The Region the pod runs in, the only one AWS takes its usage in.
        region: String,
        /// IRSA web-identity token file path (`AWS_WEB_IDENTITY_TOKEN_FILE`).
        web_identity_token_file: String,
    },
    /// Azure AKS configuration.
    Azure {
        /// ARM resource ID of the Kubernetes application (`/subscriptions/...`, any case).
        resource_id: String,
        /// Azure Marketplace plan ID.
        plan_id: String,
        /// Managed identity client ID.
        client_id: String,
    },
    /// GCP GKE configuration.
    GoogleCloud {
        /// Service Control service name.
        service_name: String,
        /// Consumer ID (`project_number:...`).
        consumer_id: String,
        /// Reporting key: the service account key, as JSON or base64 of it, as given.
        reporting_key: String,
        /// Entitlement ID, when the reporting secret has one (shown only).
        entitlement_id: Option<String>,
    },
}

/// Never prints the Google reporting key: it holds a service account's private key.
impl fmt::Debug for SelfHostedMarketplaceConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Aws {
                product_code,
                region,
                web_identity_token_file,
            } => f
                .debug_struct("Aws")
                .field("product_code", product_code)
                .field("region", region)
                .field("web_identity_token_file", web_identity_token_file)
                .finish(),
            Self::Azure {
                resource_id,
                plan_id,
                client_id,
            } => f
                .debug_struct("Azure")
                .field("resource_id", resource_id)
                .field("plan_id", plan_id)
                .field("client_id", client_id)
                .finish(),
            Self::GoogleCloud {
                service_name,
                consumer_id,
                entitlement_id,
                ..
            } => f
                .debug_struct("GoogleCloud")
                .field("service_name", service_name)
                .field("consumer_id", consumer_id)
                .field("entitlement_id", entitlement_id)
                .finish_non_exhaustive(),
        }
    }
}

/// What the environment says of the marketplace a self-hosted installation was
/// bought on (`SelfHostedMarketplaceConfigResult`): none, one whose settings are
/// complete, or one whose settings are not, with every problem named for the log
/// and the admin dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelfHostedMarketplaceSetup {
    /// `ENTERPRISE_MARKETPLACE` names no marketplace.
    None,
    /// Every setting the marketplace needs is there.
    Configured(SelfHostedMarketplaceConfig),
    /// Some are missing or wrong.
    Incomplete {
        /// The marketplace named, when it is one.
        marketplace: Option<CloudMarketplaceKind>,
        /// What is wrong, in words for the operator.
        problems: Vec<String>,
    },
}

/// The marketplaces `ENTERPRISE_MARKETPLACE` may name (`MARKETPLACE_BY_NAME`):
/// Vercel sells OneUptime Cloud only.
fn self_hosted_marketplace_named(name: &str) -> Option<CloudMarketplaceKind> {
    match name.trim().to_ascii_lowercase().as_str() {
        "aws" => Some(CloudMarketplaceKind::Aws),
        "azure" | "microsoft" => Some(CloudMarketplaceKind::Azure),
        "google-cloud" | "gcp" => Some(CloudMarketplaceKind::GoogleCloud),
        _ => None,
    }
}

/// A setting as Node reads it (`read`): trimmed, `""` when unset.
fn setting(env: &EnvSource, name: &str) -> String {
    env.get(name).map(str::trim).unwrap_or_default().to_string()
}

/// Azure fills the `global.azure` values in when it installs the extension; the
/// chart ships placeholders. A placeholder is no value (`isPlaceholder`).
fn is_placeholder(value: &str) -> bool {
    value.is_empty() || value.eq_ignore_ascii_case("DONOTMODIFY")
}

impl SelfHostedMarketplaceConfig {
    /// What the environment the marketplace editions of the chart set says
    /// (`SelfHostedMarketplaceConfig.read`). None of it grants anything by itself:
    /// an installation is billed, and licensed, only once the marketplace accepts a
    /// usage report from it.
    pub fn read(env: &EnvSource) -> SelfHostedMarketplaceSetup {
        let name = setting(env, "ENTERPRISE_MARKETPLACE");
        if name.is_empty() {
            return SelfHostedMarketplaceSetup::None;
        }
        let (marketplace, read) = match self_hosted_marketplace_named(&name) {
            Some(CloudMarketplaceKind::Aws) => (CloudMarketplaceKind::Aws, Self::read_aws(env)),
            Some(CloudMarketplaceKind::Azure) => {
                (CloudMarketplaceKind::Azure, Self::read_azure(env))
            }
            Some(_) => (
                CloudMarketplaceKind::GoogleCloud,
                Self::read_google_cloud(env),
            ),
            None => {
                return SelfHostedMarketplaceSetup::Incomplete {
                    marketplace: None,
                    problems: vec![format!(
                        "ENTERPRISE_MARKETPLACE is \"{name}\", which is not aws, azure or google-cloud."
                    )],
                }
            }
        };
        match read {
            Ok(config) => SelfHostedMarketplaceSetup::Configured(config),
            Err(problems) => SelfHostedMarketplaceSetup::Incomplete {
                marketplace: Some(marketplace),
                problems,
            },
        }
    }

    /// The complete settings, `None` when no marketplace is named, or a
    /// configuration error naming every problem.
    pub fn from_env(env: &EnvSource) -> Result<Option<Self>, MarketplaceError> {
        match Self::read(env) {
            SelfHostedMarketplaceSetup::None => Ok(None),
            SelfHostedMarketplaceSetup::Configured(config) => Ok(Some(config)),
            SelfHostedMarketplaceSetup::Incomplete { problems, .. } => {
                Err(MarketplaceError::Configuration(problems.join(" ")))
            }
        }
    }

    fn read_aws(env: &EnvSource) -> Result<Self, Vec<String>> {
        let mut problems = Vec::new();
        let requested = setting(env, "ENTERPRISE_MARKETPLACE_AWS_PRODUCT_CODE");
        let product_code = if requested.is_empty() {
            AWS_SELF_HOSTED_PRODUCT_CODES[0].to_string()
        } else if AWS_SELF_HOSTED_PRODUCT_CODES.contains(&requested.as_str()) {
            requested
        } else {
            problems.push(format!(
                "ENTERPRISE_MARKETPLACE_AWS_PRODUCT_CODE \"{requested}\" is not a OneUptime product on AWS Marketplace."
            ));
            String::new()
        };
        // AWS takes usage from EKS only when it is signed with IAM roles for service
        // accounts - the role ARN and the web-identity token file together
        // (`MarketplaceAwsCredentials`) - not EKS Pod Identity, the node's role or keys.
        let token_file = setting(env, "AWS_WEB_IDENTITY_TOKEN_FILE");
        if setting(env, "AWS_ROLE_ARN").is_empty() || token_file.is_empty() {
            problems.push("OneUptime's Kubernetes service account has no IAM role (IAM roles for service accounts). AWS Marketplace takes usage only from a pod with one: create the role with the AWSMarketplaceMeteringFullAccess policy and annotate the service account with eks.amazonaws.com/role-arn.".to_string());
        }
        let region = aws_pod_region(env);
        if region.is_none() {
            problems.push("The pod has no AWS Region (AWS_REGION). EKS sets it on pods whose service account has an IAM role; ENTERPRISE_MARKETPLACE_AWS_REGION can name it instead.".to_string());
        }
        match region {
            Some(region) if problems.is_empty() => Ok(Self::Aws {
                product_code,
                region,
                web_identity_token_file: token_file,
            }),
            _ => Err(problems),
        }
    }

    fn read_azure(env: &EnvSource) -> Result<Self, Vec<String>> {
        let resource_id = setting(env, "ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID");
        let plan_id = setting(env, "ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID");
        let client_id = setting(env, "ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID");
        let mut problems = Vec::new();
        if is_placeholder(&resource_id) {
            problems.push("ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID (global.azure.extension.resourceId) is not set. Azure sets it when it installs OneUptime from Microsoft Marketplace.".to_string());
        } else if !is_arm_resource_id(&resource_id) {
            problems.push("ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID must be the ARM resource ID of the OneUptime Kubernetes application.".to_string());
        }
        if is_placeholder(&plan_id) {
            problems.push(
                "ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID (global.azure.marketplace.planId) is not set."
                    .to_string(),
            );
        }
        if is_placeholder(&client_id) {
            problems.push(
                "ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID (global.azure.identity.clientId) is not set."
                    .to_string(),
            );
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        Ok(Self::Azure {
            resource_id,
            plan_id,
            client_id,
        })
    }

    fn read_google_cloud(env: &EnvSource) -> Result<Self, Vec<String>> {
        let service_name = setting(env, "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_SERVICE_NAME");
        let consumer_id = setting(env, "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_CONSUMER_ID");
        let entitlement_id = setting(env, "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_ENTITLEMENT_ID");
        let reporting_key = setting(env, "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_REPORTING_KEY");
        let mut problems = Vec::new();
        if service_name.is_empty() {
            problems.push("ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_SERVICE_NAME (the product's Service Control service) is not set.".to_string());
        }
        if consumer_id.is_empty() {
            problems.push("ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_CONSUMER_ID is not set: mount the reporting secret Google Cloud Marketplace created for this deployment (its consumer-id key).".to_string());
        }
        if GoogleServiceAccountKey::parse(&reporting_key).is_none() {
            problems.push("ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_REPORTING_KEY is not a service account key: mount the reporting secret's reporting-key.".to_string());
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        Ok(Self::GoogleCloud {
            service_name,
            consumer_id,
            reporting_key,
            // Shown only: a report is billed without it.
            entitlement_id: (!entitlement_id.is_empty()).then_some(entitlement_id),
        })
    }

    /// The marketplace the settings are for.
    pub fn marketplace(&self) -> CloudMarketplaceKind {
        match self {
            Self::Aws { .. } => CloudMarketplaceKind::Aws,
            Self::Azure { .. } => CloudMarketplaceKind::Azure,
            Self::GoogleCloud { .. } => CloudMarketplaceKind::GoogleCloud,
        }
    }

    /// Returns the GCP usage metric name (`${serviceName}/users`) when configured for GCP.
    pub fn gcp_metric_name(&self) -> Option<String> {
        match self {
            Self::GoogleCloud { service_name, .. } => {
                Some(format!("{service_name}/{SELF_HOSTED_USAGE_DIMENSION}"))
            }
            _ => None,
        }
    }

    /// Returns Node's canonical `CloudMarketplace` string (`"AWS"`, `"Azure"`, `"GoogleCloud"`).
    pub fn marketplace_name(&self) -> &'static str {
        self.marketplace().as_db_str()
    }
}

/// Whether `value` is an ARM resource ID: `/subscriptions/...`, in any case, as ARM
/// IDs are case-insensitive.
pub(crate) fn is_arm_resource_id(value: &str) -> bool {
    value.to_ascii_lowercase().starts_with("/subscriptions/")
}

/// The AWS Region the pod runs in: `AWS_REGION`, then `AWS_DEFAULT_REGION`, as EKS sets
/// them, and `ENTERPRISE_MARKETPLACE_AWS_REGION` only when neither names a Region
/// (`MarketplaceAwsCredentials.getRegion`).
fn aws_pod_region(env: &EnvSource) -> Option<String> {
    [
        "AWS_REGION",
        "AWS_DEFAULT_REGION",
        "ENTERPRISE_MARKETPLACE_AWS_REGION",
    ]
    .into_iter()
    .filter_map(|name| env.get(name))
    .map(|value| value.trim().to_ascii_lowercase())
    .find(|value| is_aws_region(value))
}

/// Whether `value` is written as an AWS Region code is: two or three lower-case words
/// and a number of one or two digits, joined by `-`, at most 25 characters (`isAwsRegion`).
fn is_aws_region(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    (3..=4).contains(&parts.len())
        && value.len() <= 25
        && parts.iter().enumerate().all(|(index, part)| {
            if index + 1 == parts.len() {
                (1..=2).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit())
            } else {
                !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase())
            }
        })
}

/// The license a cloud marketplace gives a self-hosted installation, going by `state`, and what an
/// administrator reads of it (`MarketplaceLicense.classify`):
/// - `Valid` until 72 hours after the usage report the marketplace last accepted, then 30 days of
///   `Grace`, then `Expired`.
/// - `Expired` at once (`reason = "marketplace-refused"`) when its latest word is that the
///   installation is not subscribed.
/// - `Missing`, which never takes a license key's place, before it accepted or refused anything.
pub(crate) fn classify_marketplace_license(
    state: &EnterpriseMarketplaceBillingState,
    now: DateTime<Utc>,
) -> LicenseSnapshot {
    let marketplace = state.marketplace().display_name();
    let unlicensed = LicenseSnapshot {
        status: LicenseStatus::Missing,
        // The marketplace's word, not a license key: nothing was verified.
        verification: LicenseVerification::None,
        source: LicenseTokenSource::None,
        reason: Some("marketplace-unverified".to_string()),
        message: None,
        company_name: None,
        user_limit: None,
        is_evaluation: false,
        features: BTreeSet::new(),
        expires_at: None,
        grace_ends_at: None,
        can_be_white_labelled: false,
        environment: None,
        valid_until_ms: now.timestamp_millis() + LICENSE_SNAPSHOT_REUSE_MS,
    };
    let (verified, refused) = (state.verified_at(), state.refused_at());
    if let Some(refused) = refused.filter(|at| verified.is_none_or(|verified| *at >= verified)) {
        let answer = state.refusal().map(|answer| format!(" ({answer})"));
        return LicenseSnapshot {
            status: LicenseStatus::Expired,
            reason: Some("marketplace-refused".to_string()),
            message: Some(format!(
                "{marketplace} says this installation is not subscribed to OneUptime Enterprise{}. Subscribe again on {marketplace}, or activate a license key.",
                answer.unwrap_or_default()
            )),
            expires_at: Some(refused),
            grace_ends_at: Some(refused),
            ..unlicensed
        };
    }
    let Some(verified) = verified else {
        return unlicensed;
    };

    let expires_at = verified + ChronoDuration::hours(MARKETPLACE_LICENSE_RENEWAL_HOURS);
    let grace_ends_at = expires_at + ChronoDuration::days(GRACE_PERIOD_DAYS);
    let written = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let not_accepted = format!(
        "{marketplace} has not accepted this installation's usage reports since {}",
        written(verified)
    );
    // Valid before the renewal deadline, not at it; grace through its last instant.
    let (status, message) = if now < expires_at {
        let billed = format!(
            "Licensed through {marketplace}: every user is billed by the hour on your {marketplace} account."
        );
        (LicenseStatus::Valid, billed)
    } else if now <= grace_ends_at {
        let ends = format!(
            "{not_accepted}. Enterprise features keep working until {}; fix the reporting (see the server logs) before then.",
            written(grace_ends_at)
        );
        (LicenseStatus::Grace, ends)
    } else {
        let over = format!("{not_accepted}, and the grace period is over.");
        (LicenseStatus::Expired, over)
    };
    let mut features = BTreeSet::new();
    if status.is_usable() {
        features.insert(EnterpriseFeature::All);
    }
    LicenseSnapshot {
        status,
        reason: Some("marketplace".to_string()),
        message: Some(message),
        features,
        expires_at: Some(expires_at),
        grace_ends_at: Some(grace_ends_at),
        ..unlicensed
    }
}

// ============================================================================
// Cloud Marketplace & Vercel Provider HTTP Routers (Per-Route Auth)
// ============================================================================

/// Stored Vercel installation state.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VercelInstallationRecord {
    /// Vercel installation ID.
    pub installation_id: String,
    /// Active billing plan ID.
    pub billing_plan_id: String,
    /// Provisioned resources (`resource_id -> resource`).
    pub resources: BTreeMap<String, VercelResourceRecord>,
}

/// Stored Vercel provisioned resource.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VercelResourceRecord {
    /// Resource ID.
    pub id: String,
    /// Product ID / slug.
    pub product_id: String,
    /// Human name.
    pub name: String,
    /// Billing plan ID.
    pub billing_plan_id: String,
    /// Secret rotation counter.
    pub secret_version: u32,
}

/// Pending buyer marketplace purchase claim stored behind HttpOnly `MarketplaceClaimToken`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingMarketplaceClaim {
    /// Marketplace source.
    pub marketplace: CloudMarketplaceKind,
    /// The marketplace's id for the purchase, as it resolved the buyer's token
    /// (`externalSubscriptionId`): AWS's license ARN, Azure's SaaS subscription id,
    /// Google's account id.
    pub external_id: String,
    /// Whether claimed or dismissed.
    pub completed: bool,
    /// When the claim stops answering (`claimTokenExpiresAt`).
    pub expires_at: DateTime<Utc>,
}

/// A purchase as the marketplace that sold it resolved a buyer's token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedMarketplacePurchase {
    /// The marketplace's id for the purchase (`externalSubscriptionId`): AWS's
    /// license ARN, Azure's SaaS subscription id, Google's account id.
    pub external_subscription_id: String,
    /// What the marketplace said of it, written onto its record (`MarketplacePurchaseFacts`):
    /// AWS the buyer's account its usage is metered against and the agreement it is read
    /// back by; Microsoft the subscription's plan, offer, quantity, tenant, purchaser and
    /// trial.
    pub facts: MarketplacePurchaseFacts,
    /// Where the marketplace says it stands, when it said so.
    pub status: Option<PurchaseStatus>,
}

impl ResolvedMarketplacePurchase {
    /// A purchase the marketplace named by `external_subscription_id` alone.
    pub fn new(external_subscription_id: impl Into<String>) -> Self {
        Self {
            external_subscription_id: external_subscription_id.into(),
            ..Self::default()
        }
    }
}

/// Why a marketplace did not resolve a buyer's token to a purchase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketplaceTokenRefusal {
    /// The token is not live: expired, forged or not this marketplace's (AWS's
    /// `ExpiredToken` or `InvalidToken`, a Google token that does not verify).
    NotLive,
    /// The marketplace named a purchase OneUptime cannot take, in words for the
    /// buyer (`AwsInboundError`).
    Refused(&'static str),
    /// The marketplace could not be asked, or its answer was not understood.
    Failed,
    /// This server does not sell through the marketplace.
    NotSold,
}

/// Resolves a buyer's token with the marketplace that issued it, before anything
/// is stored for it: AWS's `ResolveCustomer`, Azure's SaaS Fulfillment `resolve`,
/// Google's signed sign-up token (`AwsMarketplaceInbound.registerBuyer`,
/// `AzureMarketplaceInbound.resolveLandingToken`,
/// `GoogleCloudMarketplaceInbound.verifySignupToken`).
///
/// A resolver holds the credentials it asks the marketplace with: its `Debug`
/// must not print them.
#[async_trait]
pub trait MarketplacePurchaseResolver: Send + Sync + fmt::Debug {
    /// The purchase `token` is for, as `marketplace` says.
    async fn resolve(
        &self,
        marketplace: CloudMarketplaceKind,
        token: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal>;
}

/// What `Sec-Fetch-Site` says of a request this instance's own page, or the visitor
/// (address bar, bookmark), made.
const SAME_ORIGIN_FETCH_SITES: [&str; 2] = ["same-origin", "none"];

/// Whether a browser sent the request from a page that is not this instance's own
/// (`SameOriginRequest.isForeignPageRequest`): `Sec-Fetch-Site` names another page, or
/// the `Origin` is not `instance_origin`'s origin (an opaque `null`, or anything when the
/// instance has no origin, never is). A request carrying neither header is not refused:
/// over plain HTTP a browser sends no `Sec-Fetch-Site`, and every POST carries its
/// `Origin`. The `Referer` is not read.
pub(crate) fn is_foreign_page_request(headers: &HeaderMap, instance_origin: &str) -> bool {
    let fetch_site = joined_header(headers, "sec-fetch-site").to_ascii_lowercase();
    if !fetch_site.is_empty() && !SAME_ORIGIN_FETCH_SITES.contains(&fetch_site.as_str()) {
        return true;
    }
    let origin = joined_header(headers, "origin");
    if origin.is_empty() {
        return false;
    }
    match (origin_of(&origin), origin_of(instance_origin)) {
        (Some(request_origin), Some(ours)) => request_origin != ours,
        _ => true,
    }
}

/// A header as one string, `""` when it was not sent. A header sent twice is joined
/// with `,`, so it matches no accepted value: in an access decision every doubt is a no.
fn joined_header(headers: &HeaderMap, name: &str) -> String {
    let values: Vec<String> = headers
        .get_all(name)
        .iter()
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
        .collect();
    values.join(",").trim().to_string()
}

/// The origin an http(s) URL names, written as a browser writes an `Origin` header:
/// scheme and host in lower case, an IDN in punycode, the scheme's default port left out.
fn origin_of(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.origin().ascii_serialization())
}

fn extract_claim_cookie(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        if let Some((k, v)) = part.trim().split_once('=') {
            if k.trim() == MARKETPLACE_CLAIM_COOKIE && !v.trim().is_empty() {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// The key a claim token's claim is stored under: its SHA-256, in hex, as Node
/// stores `claimTokenHash` (`MarketplaceClaimToken.hash`). `None` for a value that
/// is no claim token (`MarketplaceClaimToken.isToken`: 64 lowercase hex digits).
pub fn marketplace_claim_key(token: &str) -> Option<String> {
    let is_token = token.len() == 64
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    is_token.then(|| hex::encode(digest::digest(&digest::SHA256, token.as_bytes())))
}

/// The key of the claim the request's cookie holds, if it holds a claim token.
pub(crate) fn claim_key(headers: &HeaderMap) -> Option<String> {
    marketplace_claim_key(&extract_claim_cookie(headers)?)
}

/// The page of a buyer who arrived without a purchase OneUptime can set up: what to do next, and
/// a way to OneUptime (`MarketplaceAPI.renderMessage`).
pub(crate) fn refused_arrival(title: &str, message: &str) -> Response {
    buyer_page(StatusCode::BAD_REQUEST, title, message)
}

/// The page of a buyer whose marketplace this server does not sell through
/// (`MarketplaceAPI.renderNotAvailable`).
pub(crate) fn not_sold_here(marketplace: CloudMarketplaceKind) -> Response {
    let name = marketplace.display_name();
    buyer_page(
        StatusCode::NOT_FOUND,
        &format!("{name} is not available here"),
        &format!("This OneUptime server does not sell through {name}."),
    )
}

fn buyer_page(status: StatusCode, title: &str, message: &str) -> Response {
    let page = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<style>
body {{ margin: 0; padding: 3rem 1rem; font: 1rem/1.5 system-ui, sans-serif; background: #f3f4f6; color: #111827; }}
main {{ max-width: 36rem; margin: 0 auto; padding: 1.5rem; border-radius: 0.5rem; background: #ffffff; }}
h1 {{ margin: 0; font-size: 1.25rem; }}
</style>
</head>
<body><main><h1>{title}</h1><p>{message}</p><p><a href="/">Go to OneUptime</a></p></main></body>
</html>"#
    );
    (status, Html(page)).into_response()
}

/// The `Set-Cookie` headers of a waiting purchase: the claim token's, then the marker's.
type PurchaseCookies = AppendHeaders<[(header::HeaderName, String); 2]>;

fn set_cookies(cookies: [BuiltCookie; 2]) -> PurchaseCookies {
    AppendHeaders(cookies.map(|cookie| (header::SET_COOKIE, cookie.to_header_value())))
}

/// Has the buyer's browser keep the claim token, and the marker the Dashboard looks for, for as
/// long as the claim answers (`MarketplaceClaimToken.setCookies`). Both are `Secure` whenever
/// the browser is on HTTPS, which `protocol` says.
pub(crate) fn purchase_cookies(token: &str, protocol: HttpProtocol) -> PurchaseCookies {
    let max_age = MARKETPLACE_PURCHASE_TTL_HOURS * 60 * 60;
    set_cookies([
        BuiltCookie::new(MARKETPLACE_CLAIM_COOKIE, token, protocol)
            .path(MARKETPLACE_CLAIM_COOKIE_PATH)
            .max_age(max_age)
            .http_only(true),
        BuiltCookie::new(MARKETPLACE_PURCHASE_PENDING_COOKIE, "1", protocol)
            .path(MARKETPLACE_PURCHASE_PENDING_COOKIE_PATH)
            .max_age(max_age),
    ])
}

/// Takes both cookies away again, on the paths they were set on
/// (`MarketplaceClaimToken.clearCookies`).
pub(crate) fn removed_purchase_cookies(protocol: HttpProtocol) -> PurchaseCookies {
    let removal = |name, path| BuiltCookie::removal(name, path, protocol, false);
    set_cookies([
        removal(MARKETPLACE_CLAIM_COOKIE, MARKETPLACE_CLAIM_COOKIE_PATH),
        removal(
            MARKETPLACE_PURCHASE_PENDING_COOKIE,
            MARKETPLACE_PURCHASE_PENDING_COOKIE_PATH,
        ),
    ])
}

/// The marketplace's token from what the buyer's browser posted: the HTML form AWS and
/// Google send it with (urlencoded), or a JSON body, as Node's body parsers read either.
/// `None` when the field is missing, blank, or the body is neither.
pub(crate) fn posted_token(headers: &HeaderMap, body: &[u8], field: &str) -> Option<String> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let token = match media_type.as_str() {
        "application/x-www-form-urlencoded" => url::form_urlencoded::parse(body)
            .find(|(key, _)| key == field)?
            .1
            .into_owned(),
        "application/json" => serde_json::from_slice::<serde_json::Value>(body)
            .ok()?
            .get(field)?
            .as_str()?
            .to_string(),
        _ => return None,
    };
    (!token.trim().is_empty()).then_some(token)
}

pub(crate) const NOT_FROM_ONEUPTIME: &str = "This request did not come from OneUptime.";
/// `MarketplaceAPI.getClaimedPurchase`: this browser holds no live claim.
pub(crate) const NO_PURCHASE_WAITING: &str = "There is no marketplace purchase waiting to be set up in this browser. Open OneUptime from the marketplace you bought it on again.";
/// `MarketplaceAPI.getUserId`: the request is no person's (a project API key's).
pub(crate) const PLEASE_SIGN_IN: &str = "Please sign in.";
/// The usage route's refusal of someone who may not read the project's usage.
pub(crate) const USAGE_NOT_YOURS: &str = "You need Project Owner, Project Admin, Manage Billing or a billing role to view the project's marketplace usage.";
/// The usage route's refusal of a request that names no project.
pub(crate) const CHOOSE_A_PROJECT: &str = "Choose a project first.";

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use serde_json::json;

    #[test]
    fn cloud_marketplace_kind_uses_node_db_names_and_accepts_legacy_aliases() {
        for (kind, db_str, display, legacy_alias) in [
            (CloudMarketplaceKind::Aws, "AWS", "AWS Marketplace", "aws"),
            (
                CloudMarketplaceKind::Azure,
                "Azure",
                "Microsoft Marketplace",
                "azure",
            ),
            (
                CloudMarketplaceKind::GoogleCloud,
                "GoogleCloud",
                "Google Cloud Marketplace",
                "google-cloud",
            ),
            (
                CloudMarketplaceKind::Vercel,
                "Vercel",
                "Vercel Marketplace",
                "vercel",
            ),
        ] {
            assert_eq!(kind.as_db_str(), db_str);
            assert_eq!(kind.display_name(), display);
            assert_eq!(
                serde_json::to_string(&kind).ok().as_deref(),
                Some(format!("\"{db_str}\"").as_str())
            );
            assert_eq!(
                serde_json::from_str::<CloudMarketplaceKind>(&format!("\"{legacy_alias}\"")).ok(),
                Some(kind)
            );
        }
    }

    #[test]
    fn a_stored_marketplace_name_is_read_exactly() {
        for kind in [
            CloudMarketplaceKind::Aws,
            CloudMarketplaceKind::Azure,
            CloudMarketplaceKind::GoogleCloud,
            CloudMarketplaceKind::Vercel,
        ] {
            assert_eq!(
                CloudMarketplaceKind::from_db_str(kind.as_db_str()),
                Some(kind)
            );
        }
        // Node compares the stored value as it is: no other spelling is one.
        assert_eq!(CloudMarketplaceKind::from_db_str("aws"), None);
        let gcp = SelfHostedMarketplaceConfig::GoogleCloud {
            service_name: "s".to_string(),
            consumer_id: "project_number:1".to_string(),
            reporting_key: "{}".to_string(),
            entitlement_id: None,
        };
        assert_eq!(gcp.marketplace_name(), "GoogleCloud");
        assert_eq!(gcp.gcp_metric_name().as_deref(), Some("s/users"));
        let aws = SelfHostedMarketplaceConfig::Aws {
            product_code: "pc".to_string(),
            region: "us-east-1".to_string(),
            web_identity_token_file: "/t".to_string(),
        };
        assert_eq!(aws.gcp_metric_name(), None);
        assert_eq!(aws.marketplace_name(), "AWS");
    }

    /// The administrator reads which marketplace it is, what it answered, since when it accepted no
    /// report, and what helps.
    #[test]
    fn a_marketplaces_license_says_where_it_stands() -> Result<(), Box<dyn std::error::Error>> {
        let now = DateTime::parse_from_rfc3339("2026-12-25T12:00:00Z")?.to_utc();
        let billed = "Licensed through AWS Marketplace: every user is billed by the hour on your AWS Marketplace account.";
        let grace = "AWS Marketplace has not accepted this installation's usage reports since 2026-12-20T12:00:00.000Z. Enterprise features keep working until 2027-01-22T12:00:00.000Z; fix the reporting (see the server logs) before then.";
        let over = "AWS Marketplace has not accepted this installation's usage reports since 2026-11-20T12:00:00.000Z, and the grace period is over.";
        let answered = "AWS Marketplace says this installation is not subscribed to OneUptime Enterprise (CustomerNotEntitledException). Subscribe again on AWS Marketplace, or activate a license key.";
        let refused = "AWS Marketplace says this installation is not subscribed to OneUptime Enterprise. Subscribe again on AWS Marketplace, or activate a license key.";
        for (stored, status, said) in [
            (json!({}), LicenseStatus::Missing, None),
            // Accepted again after it was refused.
            (
                json!({ "refusedAt": "2026-12-25T10:00:00Z", "verifiedAt": "2026-12-25T11:00:00Z" }),
                LicenseStatus::Valid,
                Some(billed),
            ),
            (
                json!({ "verifiedAt": "2026-12-20T12:00:00Z" }),
                LicenseStatus::Grace,
                Some(grace),
            ),
            (
                json!({ "verifiedAt": "2026-11-20T12:00:00Z" }),
                LicenseStatus::Expired,
                Some(over),
            ),
            (
                json!({
                    "verifiedAt": "2026-12-25T10:00:00Z",
                    "refusedAt": "2026-12-25T11:00:00Z",
                    "refusal": "CustomerNotEntitledException",
                }),
                LicenseStatus::Expired,
                Some(answered),
            ),
            (
                json!({ "refusedAt": "2026-12-25T11:00:00Z" }),
                LicenseStatus::Expired,
                Some(refused),
            ),
        ] {
            let mut stored = stored;
            stored["version"] = json!(1);
            stored["marketplace"] = json!("AWS");
            let state = EnterpriseMarketplaceBillingState::from_json(&stored).ok_or("no state")?;
            let license = classify_marketplace_license(&state, now);
            assert_eq!((license.status, license.message.as_deref()), (status, said));
            let is_licensed = license.features.contains(&EnterpriseFeature::All);
            assert_eq!(is_licensed, status.is_usable(), "{stored}");
        }
        Ok(())
    }

    #[test]
    fn vercel_signature_self_hosted_config_and_http_helpers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // verify_vercel_webhook_signature error paths.
        assert!(!verify_vercel_webhook_signature(b"{}", "deadbeef", ""));
        assert!(!verify_vercel_webhook_signature(
            b"{}", "not-hex!", "secret"
        ));
        let sig = sign_vercel_webhook_payload(b"{\"a\":1}", "secret")?;
        assert!(verify_vercel_webhook_signature(
            b"{\"a\":1}",
            &sig,
            "secret"
        ));

        // SelfHostedMarketplaceConfig::from_env across None / AWS / Azure / GCP / errors + Debug.
        assert_eq!(
            SelfHostedMarketplaceConfig::from_env(&EnvSource::from_pairs(std::iter::empty::<(
                &str,
                &str
            )>()))?,
            None
        );

        // Unknown marketplace name is refused as Incomplete with marketplace = None.
        let unknown_mp = EnvSource::from_pairs([("ENTERPRISE_MARKETPLACE", "vercel")]);
        assert!(SelfHostedMarketplaceConfig::from_env(&unknown_mp).is_err());

        let aws_bad = EnvSource::from_pairs([
            ("ENTERPRISE_MARKETPLACE", "aws"),
            ("ENTERPRISE_MARKETPLACE_AWS_PRODUCT_CODE", "wrong-code"),
        ]);
        assert!(SelfHostedMarketplaceConfig::from_env(&aws_bad).is_err());
        let aws_default_code = EnvSource::from_pairs([
            ("ENTERPRISE_MARKETPLACE", "aws"),
            ("AWS_ROLE_ARN", "arn:aws:iam::123:role/oneuptime"),
            ("AWS_WEB_IDENTITY_TOKEN_FILE", "/var/run/secrets/token"),
            ("AWS_REGION", "us-east-1"),
        ]);
        let aws_cfg = SelfHostedMarketplaceConfig::from_env(&aws_default_code)?
            .ok_or("expected aws default config")?;
        assert!(format!("{aws_cfg:?}").contains("us-east-1"));
        let aws_ok = EnvSource::from_pairs([
            ("ENTERPRISE_MARKETPLACE", "aws"),
            (
                "ENTERPRISE_MARKETPLACE_AWS_PRODUCT_CODE",
                AWS_SELF_HOSTED_PRODUCT_CODES[0],
            ),
            ("AWS_ROLE_ARN", "arn:aws:iam::123:role/oneuptime"),
            ("AWS_WEB_IDENTITY_TOKEN_FILE", "/var/run/secrets/token"),
            ("AWS_REGION", "us-east-1"),
        ]);
        assert!(matches!(
            SelfHostedMarketplaceConfig::from_env(&aws_ok)?,
            Some(SelfHostedMarketplaceConfig::Aws { .. })
        ));

        let azure_bad = EnvSource::from_pairs([
            ("ENTERPRISE_MARKETPLACE", "azure"),
            ("ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID", "DONOTMODIFY"),
        ]);
        assert!(SelfHostedMarketplaceConfig::from_env(&azure_bad).is_err());
        let azure_bad_arm = EnvSource::from_pairs([
            ("ENTERPRISE_MARKETPLACE", "microsoft"),
            ("ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID", "not-an-arm-id"),
            ("ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID", "plan-1"),
            ("ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID", "client-1"),
        ]);
        assert!(SelfHostedMarketplaceConfig::from_env(&azure_bad_arm).is_err());
        let azure_ok = EnvSource::from_pairs([
            ("ENTERPRISE_MARKETPLACE", "azure"),
            (
                "ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID",
                "/subscriptions/00000000-0000-0000-0000-000000000001/resourceGroups/rg/providers/Microsoft.KubernetesConfiguration/extensions/oneuptime",
            ),
            ("ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID", "plan-1"),
            ("ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID", "client-1"),
        ]);
        let azure_cfg =
            SelfHostedMarketplaceConfig::from_env(&azure_ok)?.ok_or("expected azure config")?;
        assert!(format!("{azure_cfg:?}").contains("plan-1"));

        let gcp_bad = EnvSource::from_pairs([("ENTERPRISE_MARKETPLACE", "gcp")]);
        assert!(SelfHostedMarketplaceConfig::from_env(&gcp_bad).is_err());
        let gcp_key = r#"{"client_email":"sa@proj.iam.gserviceaccount.com","private_key":"-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----"}"#;
        let gcp_ok = EnvSource::from_pairs([
            ("ENTERPRISE_MARKETPLACE", "google-cloud"),
            (
                "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_SERVICE_NAME",
                "oneuptime.endpoints.proj.cloud.goog",
            ),
            (
                "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_CONSUMER_ID",
                "project_number:12345",
            ),
            ("ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_REPORTING_KEY", gcp_key),
            (
                "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_ENTITLEMENT_ID",
                "ent-1",
            ),
        ]);
        let gcp_cfg =
            SelfHostedMarketplaceConfig::from_env(&gcp_ok)?.ok_or("expected gcp config")?;
        let gcp_debug = format!("{gcp_cfg:?}");
        assert!(gcp_debug.contains("ent-1"));
        assert!(!gcp_debug.contains("PRIVATE KEY"));

        // is_foreign_page_request across sec-fetch-site, empty origin, matching/mismatched/bad origin.
        let mut cross_site = HeaderMap::new();
        cross_site.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(is_foreign_page_request(
            &cross_site,
            "https://oneuptime.com"
        ));
        assert!(!is_foreign_page_request(
            &HeaderMap::new(),
            "https://oneuptime.com"
        ));
        let mut same_origin = HeaderMap::new();
        same_origin.insert("origin", HeaderValue::from_static("https://oneuptime.com"));
        assert!(!is_foreign_page_request(
            &same_origin,
            "https://oneuptime.com"
        ));
        let mut bad_origin = HeaderMap::new();
        bad_origin.insert("origin", HeaderValue::from_static("not a url"));
        assert!(is_foreign_page_request(
            &bad_origin,
            "https://oneuptime.com"
        ));

        let mut cookie_headers = HeaderMap::new();
        cookie_headers.insert(
            header::COOKIE,
            HeaderValue::from_static("bare; oneuptime_marketplace_claim=; other=1"),
        );
        assert_eq!(extract_claim_cookie(&cookie_headers), None);
        cookie_headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{MARKETPLACE_CLAIM_COOKIE}=tok123"))?,
        );
        assert_eq!(
            extract_claim_cookie(&cookie_headers).as_deref(),
            Some("tok123")
        );

        let mut form_ct = HeaderMap::new();
        form_ct.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        assert_eq!(
            posted_token(
                &form_ct,
                b"x-amzn-marketplace-token=formtok",
                "x-amzn-marketplace-token"
            )
            .as_deref(),
            Some("formtok")
        );
        assert_eq!(posted_token(&form_ct, b"other=1", "x"), None);

        let mut json_ct = HeaderMap::new();
        json_ct.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        assert_eq!(
            posted_token(
                &json_ct,
                br#"{"x-amzn-marketplace-token":"abc"}"#,
                "x-amzn-marketplace-token"
            )
            .as_deref(),
            Some("abc")
        );
        assert_eq!(posted_token(&json_ct, b"{not-json", "x"), None);
        assert_eq!(posted_token(&json_ct, b"{}", "x"), None);
        assert_eq!(posted_token(&json_ct, br#"{"x":123}"#, "x"), None);
        let mut text_ct = HeaderMap::new();
        text_ct.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        assert_eq!(posted_token(&text_ct, b"x=1", "x"), None);
        Ok(())
    }
}
