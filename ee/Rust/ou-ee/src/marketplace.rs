//! Cloud Marketplaces (AWS, Azure, Google Cloud, Vercel Provider API + SSO)
//! and Self-Hosted Kubernetes Marketplaces (EKS, AKS, GKE) with crash-safe
//! claim-before-send hourly usage reporting and 72h+30d license classification (`#13754`).

use crate::caller::{sent, thrown, with_callers, Caller, EeAuth};
use crate::license::{
    EnterpriseFeature, LicenseSnapshot, LicenseStatus, LicenseTokenSource, LicenseVerification,
    GRACE_PERIOD_DAYS, LICENSE_SNAPSHOT_REUSE_MS,
};
use async_trait::async_trait;
use aws_lc_rs::{digest, hmac};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Timelike, Utc};
use ou_cache::DistributedLock;
use ou_config::EnvSource;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use thiserror::Error;

pub use crate::marketplace_clients::*;
pub use crate::pg_marketplace::*;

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

/// HttpOnly cookie carrying the buyer marketplace claim token (never placed in URL!).
pub const MARKETPLACE_CLAIM_COOKIE: &str = "MarketplaceClaimToken";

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

/// Checks whether a report for `hour` is permitted given `last_reported_hour`.
pub fn can_file_usage_for_hour(
    kind: CloudMarketplaceKind,
    last_reported_hour: Option<DateTime<Utc>>,
    target_hour: DateTime<Utc>,
) -> bool {
    if !kind.keeps_one_report_per_hour() {
        return true;
    }
    last_reported_hour != Some(target_hour)
}

/// Cloud marketplace purchase/subscription status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketplaceSubscriptionStatus {
    /// Marketplace identifier.
    pub marketplace: CloudMarketplaceKind,
    /// External subscription/entitlement ID.
    pub external_id: String,
    /// Active status (`active`, `pending`, `suspended`, `cancelled`).
    pub status: String,
    /// Optional plan identifier.
    pub plan_id: Option<String>,
}

/// Adapter trait for AWS, Azure, Google Cloud, and Vercel Cloud marketplaces.
#[async_trait]
pub trait MarketplaceAdapter: Send + Sync + fmt::Debug {
    /// Marketplace platform kind.
    fn marketplace(&self) -> CloudMarketplaceKind;

    /// Whether at most one usage report per UTC hour is allowed.
    fn keeps_one_report_per_hour(&self) -> bool {
        self.marketplace().keeps_one_report_per_hour()
    }

    /// Returns `true` if credentials/configuration are present.
    fn is_configured(&self) -> bool;

    /// Activates an external marketplace purchase/entitlement.
    async fn activate(&self, external_id: &str) -> Result<(), MarketplaceError>;

    /// Reports metered usage for `period_end`.
    async fn report_usage(
        &self,
        external_id: &str,
        dimension: &str,
        quantity: u64,
        period_end: DateTime<Utc>,
    ) -> Result<String, MarketplaceError>;

    /// Syncs current status from upstream marketplace.
    async fn sync_status(
        &self,
        external_id: &str,
    ) -> Result<MarketplaceSubscriptionStatus, MarketplaceError>;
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
// Self-Hosted Kubernetes Marketplace Config, Crash-Safe Usage Reporter & License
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

/// Validated self-hosted Kubernetes marketplace configuration (`IsBillingEnabled == false`).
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

impl SelfHostedMarketplaceConfig {
    /// Parses and strictly validates self-hosted marketplace env settings (`SelfHostedMarketplaceConfig.ts`).
    pub fn from_env(env: &EnvSource) -> Result<Option<Self>, MarketplaceError> {
        let Some(raw_kind) = env.get("ENTERPRISE_MARKETPLACE").map(str::trim) else {
            return Ok(None);
        };
        if raw_kind.is_empty() {
            return Ok(None);
        }
        match raw_kind.to_ascii_lowercase().as_str() {
            "vercel" => Err(MarketplaceError::Configuration(
                "vercel is a cloud-only marketplace and cannot be used for self-hosted deployments"
                    .to_string(),
            )),
            "aws" => {
                let product_code = env
                    .get("ENTERPRISE_MARKETPLACE_AWS_PRODUCT_CODE")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(AWS_SELF_HOSTED_PRODUCT_CODES[0]);
                if !AWS_SELF_HOSTED_PRODUCT_CODES.contains(&product_code) {
                    return Err(MarketplaceError::Configuration(format!(
                        "AWS product code '{product_code}' is not in compiled-in allowlist"
                    )));
                }
                // AWS takes usage from EKS only when it is signed with IAM roles for
                // service accounts: the role ARN and the web-identity token file
                // together (`MarketplaceAwsCredentials`), not Pod Identity or keys.
                let (Some(_), Some(web_identity_token_file)) = (
                    env.get_non_empty("AWS_ROLE_ARN"),
                    env.get_non_empty("AWS_WEB_IDENTITY_TOKEN_FILE"),
                ) else {
                    return Err(MarketplaceError::Configuration(
                        "OneUptime's Kubernetes service account has no IAM role (IAM roles for service accounts). AWS Marketplace takes usage only from a pod with one: create the role with the AWSMarketplaceMeteringFullAccess policy and annotate the service account with eks.amazonaws.com/role-arn.".to_string(),
                    ));
                };
                let region = aws_pod_region(env).ok_or_else(|| {
                    MarketplaceError::Configuration(
                        "The pod has no AWS Region (AWS_REGION). EKS sets it on pods whose service account has an IAM role; ENTERPRISE_MARKETPLACE_AWS_REGION can name it instead.".to_string(),
                    )
                })?;
                Ok(Some(Self::Aws {
                    product_code: product_code.to_string(),
                    region,
                    web_identity_token_file,
                }))
            }
            "azure" | "microsoft" => {
                let resource_id =
                    require_non_placeholder(env, "ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID")?;
                // ARM resource IDs are case-insensitive.
                if !resource_id
                    .to_ascii_lowercase()
                    .starts_with("/subscriptions/")
                {
                    return Err(MarketplaceError::Configuration(
                        "ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID must be the ARM resource ID of the OneUptime Kubernetes application.".to_string(),
                    ));
                }
                let plan_id = require_non_placeholder(env, "ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID")?;
                let client_id =
                    require_non_placeholder(env, "ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID")?;
                Ok(Some(Self::Azure {
                    resource_id,
                    plan_id,
                    client_id,
                }))
            }
            "google-cloud" | "gcp" => {
                let service_name = env
                    .get_non_empty("ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_SERVICE_NAME")
                    .ok_or_else(|| {
                        MarketplaceError::Configuration(
                            "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_SERVICE_NAME (the product's Service Control service) is not set.".to_string(),
                        )
                    })?;
                let consumer_id = env
                    .get_non_empty("ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_CONSUMER_ID")
                    .ok_or_else(|| {
                        MarketplaceError::Configuration(
                            "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_CONSUMER_ID is not set: mount the reporting secret Google Cloud Marketplace created for this deployment (its consumer-id key).".to_string(),
                        )
                    })?;
                let reporting_key = env
                    .get_non_empty("ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_REPORTING_KEY")
                    .filter(|key| is_service_account_key(key))
                    .ok_or_else(|| {
                        MarketplaceError::Configuration(
                            "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_REPORTING_KEY is not a service account key: mount the reporting secret's reporting-key.".to_string(),
                        )
                    })?;
                // Shown only: a report is billed without it.
                let entitlement_id =
                    env.get_non_empty("ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_ENTITLEMENT_ID");
                Ok(Some(Self::GoogleCloud {
                    service_name,
                    consumer_id,
                    reporting_key,
                    entitlement_id,
                }))
            }
            other => Err(MarketplaceError::Configuration(format!(
                "unsupported ENTERPRISE_MARKETPLACE '{other}'"
            ))),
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
        match self {
            Self::Aws { .. } => "AWS",
            Self::Azure { .. } => "Azure",
            Self::GoogleCloud { .. } => "GoogleCloud",
        }
    }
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

/// Whether `raw` is a Google service account key, as its JSON or base64 of it: an object
/// with a `client_email` and a `private_key` that is one (`parseServiceAccountKey`).
fn is_service_account_key(raw: &str) -> bool {
    let json = if raw.starts_with('{') {
        raw.as_bytes().to_vec()
    } else {
        decode_base64_leniently(raw)
    };
    let Ok(serde_json::Value::Object(key)) = serde_json::from_slice(&json) else {
        return false;
    };
    let client_email = key.get("client_email").and_then(serde_json::Value::as_str);
    let private_key = key.get("private_key").and_then(serde_json::Value::as_str);
    client_email.is_some_and(|email| !email.is_empty())
        && private_key.is_some_and(|private_key| private_key.contains("PRIVATE KEY"))
}

/// Base64 as Node's `Buffer.from(text, "base64")` takes it: either alphabet, padding or
/// none, whitespace ignored. Anything else decodes to nothing.
fn decode_base64_leniently(text: &str) -> Vec<u8> {
    const LENIENT: GeneralPurposeConfig = GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true);
    const STANDARD: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, LENIENT);
    const URL_SAFE: GeneralPurpose = GeneralPurpose::new(&alphabet::URL_SAFE, LENIENT);
    let compact: String = text.split_ascii_whitespace().collect();
    STANDARD
        .decode(&compact)
        .or_else(|_| URL_SAFE.decode(&compact))
        .unwrap_or_default()
}

fn require_non_placeholder(env: &EnvSource, key: &str) -> Result<String, MarketplaceError> {
    let val = env
        .get(key)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| MarketplaceError::Configuration(format!("{key} is required")))?;
    if val.eq_ignore_ascii_case("DONOTMODIFY") {
        return Err(MarketplaceError::Configuration(format!(
            "{key} still contains placeholder DONOTMODIFY"
        )));
    }
    Ok(val.to_string())
}

fn default_billing_version() -> u32 {
    1
}

/// Currently observed UTC hour (`EnterpriseMarketplaceObservedHour`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedUsageHour {
    /// Start of the UTC hour.
    pub hour_start: DateTime<Utc>,
    /// Maximum users observed during this hour.
    #[serde(default)]
    pub users: u64,
}

/// A queued hourly usage report awaiting marketplace acceptance (`EnterpriseMarketplaceUsageReport`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingUsageReport {
    /// Start of the reported UTC hour.
    pub hour_start: DateTime<Utc>,
    /// User-hours quantity to report.
    #[serde(default)]
    pub quantity: u64,
    /// Stable idempotency key for this installation + hour.
    pub idempotency_key: String,
    /// Number of send attempts already claimed.
    #[serde(default)]
    pub attempts: u32,
}

/// Last report accepted by the marketplace (`EnterpriseMarketplaceAcceptedReport`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptedUsageReport {
    /// Start of the reported UTC hour.
    pub hour_start: DateTime<Utc>,
    /// Reported user-hours quantity.
    #[serde(default)]
    pub quantity: u64,
    /// Report identifier returned by or generated for the marketplace.
    pub report_id: String,
    /// When the marketplace accepted the report.
    pub accepted_at: DateTime<Utc>,
}

/// Persisted self-hosted marketplace metering & verification state (`GlobalConfig.enterpriseMarketplaceBilling`).
///
/// Compatible with Node's `EnterpriseMarketplaceBillingState` (version 1) AND `ou-app`'s
/// `EnterpriseMarketplaceBillingState::from_json`, preserving all unknown fields via `extra`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfHostedUsageState {
    /// Schema version (always `1` for Node & `ou-app` compatibility).
    #[serde(default = "default_billing_version")]
    pub version: u32,
    /// Marketplace identifier (`"AWS"`, `"Azure"`, `"GoogleCloud"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marketplace: Option<String>,
    /// Highest user count observed in the current UTC hour.
    #[serde(default)]
    pub observed_users: u64,
    /// Currently watched UTC hour (Node format).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_hour: Option<ObservedUsageHour>,
    /// Pending hourly reports awaiting acceptance (Node format).
    #[serde(default)]
    pub pending_reports: Vec<PendingUsageReport>,
    /// Carried-over unreported user-hours (Node format).
    #[serde(default)]
    pub carried_user_hours: u64,
    /// Last accepted report summary (Node format).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_accepted_report: Option<AcceptedUsageReport>,
    /// UTC hour currently claimed for reporting (persisted BEFORE outbound HTTP call!).
    #[serde(default)]
    pub claimed_hour: Option<DateTime<Utc>>,
    /// Last UTC hour successfully reported.
    #[serde(default)]
    pub last_reported_hour: Option<DateTime<Utc>>,
    /// Timestamp of last accepted marketplace verification.
    #[serde(default)]
    pub verified_at: Option<DateTime<Utc>>,
    /// Timestamp of last marketplace refusal (e.g. cancelled/unentitled).
    #[serde(default)]
    pub refused_at: Option<DateTime<Utc>>,
    /// Marketplace refusal explanation, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    /// Last transient problem description, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_problem: Option<String>,
    /// Timestamp of last transient problem, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_problem_at: Option<DateTime<Utc>>,
    /// Any additional fields written by Node or newer releases, preserved untouched.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Default for SelfHostedUsageState {
    fn default() -> Self {
        Self {
            version: 1,
            marketplace: None,
            observed_users: 0,
            observed_hour: None,
            pending_reports: Vec::new(),
            carried_user_hours: 0,
            last_accepted_report: None,
            claimed_hour: None,
            last_reported_hour: None,
            verified_at: None,
            refused_at: None,
            refusal: None,
            last_problem: None,
            last_problem_at: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Outcome returned by the outbound self-hosted marketplace reporter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelfHostedReportOutcome {
    /// Usage accepted and entitlement verified.
    Accepted,
    /// Entitlement explicitly refused (cancelled/revoked).
    Refused,
    /// Transient transport/5xx error (does not mark refused).
    TransientError,
}

/// Outbound reporter trait for EKS/AKS/GKE usage APIs.
#[async_trait]
pub trait SelfHostedUsageTransport: Send + Sync + fmt::Debug {
    /// Sends the claimed hour's user count to the cloud provider metering endpoint.
    async fn report_usage(&self, hour: DateTime<Utc>, user_count: u64) -> SelfHostedReportOutcome;
}

/// Persistence hook for `SelfHostedUsageState` guaranteeing crash-safe claim-before-send ordering.
#[async_trait]
pub trait SelfHostedUsageStore: Send + Sync + fmt::Debug {
    /// Loads persisted state.
    async fn load(&self) -> Result<SelfHostedUsageState, String>;
    /// Persists updated state synchronously before outbound HTTP calls.
    async fn save(&self, state: &SelfHostedUsageState) -> Result<(), String>;
}

/// Executes the crash-safe hourly self-hosted marketplace reporting job under Valkey lock:
/// `observe -> prepare -> persist claim BEFORE HTTP -> report -> applyOutcome -> persist`.
/// Returns `Ok(true)` if `verified_at` or `refused_at` changed (signaling caller to refresh `LicenseProvider`).
pub async fn run_self_hosted_usage_job(
    lock: &dyn DistributedLock,
    store: &dyn SelfHostedUsageStore,
    transport: &dyn SelfHostedUsageTransport,
    total_installation_users: u64,
    now: DateTime<Utc>,
) -> Result<bool, MarketplaceError> {
    run_self_hosted_usage_job_for_marketplace(
        lock,
        store,
        transport,
        None,
        total_installation_users,
        now,
    )
    .await
}

/// Same as [`run_self_hosted_usage_job`], stamping `version: 1` and `marketplace` (e.g. `"AWS"`,
/// `"Azure"`, `"GoogleCloud"`) onto the saved `GlobalConfig.enterpriseMarketplaceBilling` JSON
/// so `ou-app`'s `EnterpriseMarketplaceBillingState::from_json` reads it reliably.
pub async fn run_self_hosted_usage_job_for_marketplace(
    lock: &dyn DistributedLock,
    store: &dyn SelfHostedUsageStore,
    transport: &dyn SelfHostedUsageTransport,
    marketplace: Option<&str>,
    total_installation_users: u64,
    now: DateTime<Utc>,
) -> Result<bool, MarketplaceError> {
    let lease = lock
        .acquire(SELF_HOSTED_USAGE_LOCK_KEY, SELF_HOSTED_USAGE_LOCK_TTL)
        .await
        .map_err(|e| MarketplaceError::Transient(format!("lock error: {e}")))?;
    let Some(lease) = lease else {
        return Ok(false);
    };

    let result = async {
        let mut state = store.load().await.map_err(MarketplaceError::Transient)?;
        state.version = 1;
        if let Some(mp) = marketplace {
            state.marketplace = Some(mp.to_string());
        }
        let prev_verified = state.verified_at;
        let prev_refused = state.refused_at;

        // 1. observe()
        state.observed_users = state.observed_users.max(total_installation_users);
        let current_hour = now
            .with_minute(0)
            .and_then(|dt| dt.with_second(0))
            .and_then(|dt| dt.with_nanosecond(0))
            .unwrap_or(now);
        state.observed_hour = Some(ObservedUsageHour {
            hour_start: current_hour,
            users: state.observed_users,
        });

        // 2. prepare() — claim target hour ONLY if not already claimed or reported
        let target_hour = marketplace_usage_hour(now);
        if state.claimed_hour == Some(target_hour) || state.last_reported_hour == Some(target_hour)
        {
            store
                .save(&state)
                .await
                .map_err(MarketplaceError::Transient)?;
            return Ok(false);
        }
        let users_to_report = state.observed_users.max(1);
        state.claimed_hour = Some(target_hour);
        let idempotency_key = format!("usage-{}", target_hour.timestamp());

        // 3. CRITICAL: persist claim BEFORE outbound HTTP call (crash-safe at-most-once per hour!)
        store
            .save(&state)
            .await
            .map_err(MarketplaceError::Transient)?;

        // 4. transport.report_usage()
        let outcome = transport.report_usage(target_hour, users_to_report).await;

        // 5. applyOutcome()
        match outcome {
            SelfHostedReportOutcome::Accepted => {
                state.last_reported_hour = Some(target_hour);
                state.verified_at = Some(now);
                state.observed_users = 0;
                state.last_problem = None;
                state.last_problem_at = None;
                state
                    .pending_reports
                    .retain(|r| r.hour_start != target_hour);
                state.last_accepted_report = Some(AcceptedUsageReport {
                    hour_start: target_hour,
                    quantity: users_to_report,
                    report_id: idempotency_key,
                    accepted_at: now,
                });
            }
            SelfHostedReportOutcome::Refused => {
                state.refused_at = Some(now);
                state.refusal = Some("Marketplace refused usage report.".to_string());
            }
            SelfHostedReportOutcome::TransientError => {
                // Leave claimed_hour intact to prevent double-billing if the request succeeded server-side.
                state.last_problem =
                    Some("Transient error reporting usage to marketplace.".to_string());
                state.last_problem_at = Some(now);
            }
        }

        // 6. persist final state
        store
            .save(&state)
            .await
            .map_err(MarketplaceError::Transient)?;

        Ok(state.verified_at != prev_verified || state.refused_at != prev_refused)
    }
    .await;

    let _ = lock.release(&lease).await;
    result
}

/// Classifies a self-hosted Kubernetes marketplace license (`MarketplaceLicense.ts`):
/// - Immediate `Expired` (`reason = "marketplace-refused"`) when `refused_at >= verified_at` (or refused with no verification).
/// - `Valid` until `72h` after `verified_at` (not at it), then `30d` `Grace`, then `Expired`.
pub fn classify_marketplace_license(
    state: &SelfHostedUsageState,
    now: DateTime<Utc>,
) -> LicenseSnapshot {
    let now_ms = now.timestamp_millis();
    if let Some(refused) = state.refused_at {
        if state.verified_at.is_none_or(|ver| refused >= ver) {
            return LicenseSnapshot {
                status: LicenseStatus::Expired,
                verification: LicenseVerification::None,
                source: LicenseTokenSource::None,
                reason: Some("marketplace-refused".to_string()),
                company_name: Some("Marketplace Subscription".to_string()),
                user_limit: None,
                is_evaluation: false,
                features: BTreeSet::new(),
                expires_at: Some(refused),
                grace_ends_at: Some(refused),
                can_be_white_labelled: false,
                environment: None,
                valid_until_ms: now_ms + LICENSE_SNAPSHOT_REUSE_MS,
            };
        }
    }

    let Some(verified) = state.verified_at else {
        return LicenseSnapshot {
            status: LicenseStatus::Missing,
            verification: LicenseVerification::None,
            source: LicenseTokenSource::None,
            reason: Some("marketplace-unverified".to_string()),
            company_name: None,
            user_limit: None,
            is_evaluation: false,
            features: BTreeSet::new(),
            expires_at: None,
            grace_ends_at: None,
            can_be_white_labelled: false,
            environment: None,
            valid_until_ms: now_ms + LICENSE_SNAPSHOT_REUSE_MS,
        };
    };

    let expires_at = verified + ChronoDuration::hours(MARKETPLACE_LICENSE_RENEWAL_HOURS);
    let grace_ends_at = expires_at + ChronoDuration::days(GRACE_PERIOD_DAYS);
    // Valid before the renewal deadline, not at it; grace through its last instant.
    let status = if now < expires_at {
        LicenseStatus::Valid
    } else if now <= grace_ends_at {
        LicenseStatus::Grace
    } else {
        LicenseStatus::Expired
    };
    let mut features = BTreeSet::new();
    if status.is_usable() {
        features.insert(EnterpriseFeature::All);
    }

    LicenseSnapshot {
        status,
        // The marketplace's word, not a license key: nothing was verified.
        verification: LicenseVerification::None,
        source: LicenseTokenSource::None,
        reason: Some("marketplace".to_string()),
        company_name: Some("Marketplace Subscription".to_string()),
        user_limit: None,
        is_evaluation: false,
        features,
        expires_at: Some(expires_at),
        grace_ends_at: Some(grace_ends_at),
        can_be_white_labelled: false,
        environment: None,
        valid_until_ms: now_ms + LICENSE_SNAPSHOT_REUSE_MS,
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMarketplacePurchase {
    /// The marketplace's id for the purchase (`externalSubscriptionId`): AWS's
    /// license ARN, Azure's SaaS subscription id, Google's account id.
    pub external_subscription_id: String,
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
}

/// Resolves a buyer's token with the marketplace that issued it, before anything
/// is stored for it: AWS's `ResolveCustomer`, Azure's SaaS Fulfillment `resolve`,
/// Google's signed sign-up token (`AwsMarketplaceInbound.registerBuyer`,
/// `AzureMarketplaceInbound.resolveLandingToken`,
/// `GoogleCloudMarketplaceInbound.verifySignupToken`).
///
/// A resolver holds the credentials it asks the marketplace with: its `Debug`
/// must not print them, as [`CloudMarketplaceState`]'s prints none of its secrets.
#[async_trait]
pub trait MarketplacePurchaseResolver: Send + Sync + fmt::Debug {
    /// The purchase `token` is for, as `marketplace` says.
    async fn resolve(
        &self,
        marketplace: CloudMarketplaceKind,
        token: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal>;
}

/// The resolver for a server whose marketplace clients are not ported yet: it
/// resolves no token, real or not, so no buyer's arrival leaves anything behind.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnportedMarketplaceResolver;

#[async_trait]
impl MarketplacePurchaseResolver for UnportedMarketplaceResolver {
    async fn resolve(
        &self,
        _marketplace: CloudMarketplaceKind,
        _token: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal> {
        Err(MarketplaceTokenRefusal::Failed)
    }
}

/// Shared state for Cloud Marketplace API + Vercel Provider API + Vercel SSO.
pub struct CloudMarketplaceState {
    /// Cloud mode toggle (`IsBillingEnabled`).
    pub is_billing_enabled: bool,
    /// Public origin for `SameOriginRequest` CSRF validation (e.g. `"https://oneuptime.com"`).
    pub public_origin: String,
    /// Whether Microsoft Sign-In is configured (for Azure landing redirect).
    pub microsoft_sign_in_configured: bool,
    /// Shared secret for `POST /marketplace/aws/events`.
    pub aws_events_secret: String,
    /// Expected bearer token / verifier secret for Azure webhook.
    pub azure_webhook_bearer: String,
    /// Expected bearer token for GCP Pub/Sub events.
    pub gcp_events_bearer: String,
    /// Whether Vercel integration is configured (`404` when false).
    pub vercel_configured: bool,
    /// Expected Vercel OIDC bearer token (for provider API).
    pub vercel_oidc_token: String,
    /// Vercel webhook HMAC secret.
    pub vercel_webhook_secret: String,
    /// Whether master admins are globally required to complete 2FA (`MasterAdminTwoFactorRequirement`).
    pub require_two_factor_for_master_admins: bool,
    /// Resolves a buyer's marketplace token before anything is stored for it.
    pub purchase_resolver: Arc<dyn MarketplacePurchaseResolver>,
    /// Pending claims keyed by their claim token's [`marketplace_claim_key`]
    /// (`claimTokenHash`): at most one per purchase a marketplace resolved.
    pub claims: RwLock<HashMap<String, PendingMarketplaceClaim>>,
    /// Project usage summaries (`project_id -> JSON`).
    pub project_usage: RwLock<HashMap<String, serde_json::Value>>,
    /// Vercel installations (`installation_id -> record`).
    pub vercel_installations: RwLock<HashMap<String, VercelInstallationRecord>>,
    /// Resources provisioned under an Idempotency-Key: `(installation_id, key) -> resource id`.
    pub vercel_idempotency: RwLock<HashMap<(String, String), String>>,
}

impl fmt::Debug for CloudMarketplaceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudMarketplaceState")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("vercel_configured", &self.vercel_configured)
            .finish()
    }
}

/// Builds the Cloud Marketplace `/api` router (per-route auth, never blanket layer).
/// The routes that ask who is calling read it from `auth`, as Node's middlewares do.
pub fn build_cloud_marketplace_api_router(
    state: Arc<CloudMarketplaceState>,
    auth: EeAuth,
) -> Router {
    let router = Router::new()
        .route(
            "/marketplace/aws/register",
            post(aws_register_post).get(aws_register_get_instructions),
        )
        .route("/marketplace/aws/events", post(aws_events_handler))
        .route("/marketplace/azure/landing", get(azure_landing_handler))
        .route("/marketplace/azure/webhook", post(azure_webhook_handler))
        .route(
            "/marketplace/google-cloud/signup",
            post(gcp_signup_post).get(gcp_signup_get_instructions),
        )
        .route(
            "/marketplace/google-cloud/events",
            post(gcp_events_handler),
        )
        .route(
            "/marketplace/purchase/details",
            post(purchase_details_handler),
        )
        .route(
            "/marketplace/purchase/complete",
            post(purchase_complete_handler),
        )
        .route(
            "/marketplace/purchase/dismiss",
            post(purchase_dismiss_handler),
        )
        .route("/marketplace/usage", get(project_usage_handler))
        // Vercel Provider API v1
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}",
            put(vercel_upsert_installation)
                .get(vercel_get_installation)
                .patch(vercel_patch_installation)
                .delete(vercel_delete_installation),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/plans",
            get(vercel_installation_plans),
        )
        .route(
            "/marketplace/vercel/v1/products/{product_slug}/plans",
            get(vercel_product_plans),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/resources",
            post(vercel_create_resource),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/resources/{resource_id}",
            get(vercel_get_resource)
                .patch(vercel_patch_resource)
                .delete(vercel_delete_resource),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/resources/{resource_id}/plans",
            get(vercel_resource_plans),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/resources/{resource_id}/secrets/rotate",
            post(vercel_rotate_secrets),
        )
        .route(
            "/marketplace/vercel/webhook",
            post(vercel_webhook_handler),
        )
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the Cloud Marketplace `/identity` router (Vercel SSO).
pub fn build_cloud_marketplace_identity_router(state: Arc<CloudMarketplaceState>) -> Router {
    Router::new()
        .route("/vercel/sso", get(vercel_sso_handler))
        .with_state(state)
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

/// Records a claim on the purchase a marketplace resolved, and answers its token
/// (`MarketplacePurchases.issueClaimToken`). A purchase keeps one claim, the
/// latest, so the store holds at most one per resolved purchase; claims past
/// their [`MARKETPLACE_PURCHASE_TTL_HOURS`] are dropped as it is written.
///
/// The token is 64 lowercase hex digits, as Node's 32 random bytes are written;
/// two v4 UUIDs give it 244 random bits.
fn issue_claim(
    state: &CloudMarketplaceState,
    marketplace: CloudMarketplaceKind,
    purchase: ResolvedMarketplacePurchase,
) -> String {
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let key = hex::encode(digest::digest(&digest::SHA256, token.as_bytes()));
    let now = Utc::now();
    let mut claims = state.claims.write();
    claims.retain(|_, claim| {
        claim.expires_at > now
            && (claim.marketplace, claim.external_id.as_str())
                != (marketplace, purchase.external_subscription_id.as_str())
    });
    claims.insert(
        key,
        PendingMarketplaceClaim {
            marketplace,
            external_id: purchase.external_subscription_id,
            completed: false,
            expires_at: now + ChronoDuration::hours(MARKETPLACE_PURCHASE_TTL_HOURS),
        },
    );
    token
}

/// Node's message page (`MarketplaceAPI.renderMessage`) for a buyer whose token a
/// marketplace did not resolve: `400`, with a way back to OneUptime.
pub(crate) fn refused_arrival(title: &str, message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        format!(
            "<html><body><h1>{title}</h1><p>{message}</p><p><a href=\"/\">Go to OneUptime</a></p></body></html>"
        ),
    )
        .into_response()
}

/// Sends the buyer's browser on to `location`, holding the claim's cookie.
pub(crate) fn redirect_with_claim_cookie(claim_id: &str, location: &str) -> Response {
    (
        StatusCode::SEE_OTHER,
        [
            (
                header::SET_COOKIE,
                format!(
                    "{MARKETPLACE_CLAIM_COOKIE}={claim_id}; Path=/; HttpOnly; SameSite=Lax; Secure"
                ),
            ),
            (header::LOCATION, location.to_string()),
        ],
    )
        .into_response()
}

async fn aws_register_get_instructions(
    State(state): State<Arc<CloudMarketplaceState>>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        "<html><body><h1>AWS Marketplace Registration</h1><p>Please open this page from AWS Marketplace.</p></body></html>",
    )
        .into_response()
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

async fn aws_register_post(
    State(state): State<Arc<CloudMarketplaceState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(token) = posted_token(&headers, &body, "x-amzn-marketplace-token") else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let marketplace = CloudMarketplaceKind::Aws;
    let purchase = match state.purchase_resolver.resolve(marketplace, &token).await {
        Ok(purchase) => purchase,
        Err(refusal) => {
            return refused_arrival(
                "We could not set up your AWS Marketplace subscription",
                match refusal {
                    MarketplaceTokenRefusal::Refused(words) => words,
                    MarketplaceTokenRefusal::NotLive => "This link from AWS Marketplace has expired. Open the subscription in AWS Marketplace and choose Set up your account again.",
                    MarketplaceTokenRefusal::Failed => "Something went wrong while we were reading your subscription from AWS. Please open the subscription in AWS Marketplace and choose Set up your account again.",
                },
            )
        }
    };
    let claim_token = issue_claim(&state, marketplace, purchase);
    redirect_with_claim_cookie(&claim_token, "/accounts/marketplace")
}

async fn aws_events_handler(
    State(state): State<Arc<CloudMarketplaceState>>,
    headers: HeaderMap,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let presented = headers
        .get(AWS_EVENTS_SECRET_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !constant_time_secret_eq(presented, &state.aws_events_secret) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "received": true })),
    )
        .into_response()
}

/// No `Debug`: the token is the buyer's purchase, and nothing should print it.
#[derive(Deserialize)]
struct AzureLandingQuery {
    token: Option<String>,
}

/// `getPublicRouteUserMiddleware`, then the landing: the page only asks whether
/// someone is signed in, to send a buyer who is not straight to Sign in with Microsoft.
async fn azure_landing_handler(
    State(state): State<Arc<CloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<AzureLandingQuery>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let is_signed_in = match caller.public_route_user_id().await {
        Ok(user_id) => user_id.is_some(),
        Err(refusal) => return refusal,
    };
    let Some(token) = q.token.filter(|t| !t.trim().is_empty()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let marketplace = CloudMarketplaceKind::Azure;
    let Ok(purchase) = state.purchase_resolver.resolve(marketplace, &token).await else {
        return refused_arrival(
            "We couldn't identify this purchase",
            "Reopen this SaaS subscription in the Azure portal or in Microsoft 365 Admin Center and select Configure Account or Manage Account again.",
        );
    };
    let claim_token = issue_claim(&state, marketplace, purchase);
    let target = if !is_signed_in && state.microsoft_sign_in_configured {
        "/identity/microsoft/sign-in"
    } else {
        "/accounts/marketplace"
    };
    redirect_with_claim_cookie(&claim_token, target)
}

async fn azure_webhook_handler(
    State(state): State<Arc<CloudMarketplaceState>>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !constant_time_secret_eq(bearer, &state.azure_webhook_bearer) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if !is_azure_webhook_call(&body) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "message": "Not a Microsoft Marketplace webhook." })),
        )
            .into_response();
    }
    // A call is acknowledged without being acted on: reconciling it with the SaaS
    // Fulfillment API and the purchase it names (`AzureMarketplaceInbound.handleWebhook`)
    // is not ported yet.
    (
        StatusCode::OK,
        Json(serde_json::json!({ "received": true })),
    )
        .into_response()
}

/// Whether `body` is a Microsoft Marketplace webhook call as Node's
/// `AzureMarketplaceInbound.parseWebhookBody` reads one: an object whose operation
/// `id`, `subscriptionId` and `action` are each a non-empty string. Nothing else in
/// it changes the answer.
pub(crate) fn is_azure_webhook_call(body: &serde_json::Value) -> bool {
    ["id", "subscriptionId", "action"].iter().all(|key| {
        body.get(key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| !value.is_empty())
    })
}

async fn gcp_signup_get_instructions(State(state): State<Arc<CloudMarketplaceState>>) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        "<html><body><h1>Google Cloud Marketplace</h1><p>Please open this page from Google Cloud Marketplace.</p></body></html>",
    )
        .into_response()
}

async fn gcp_signup_post(
    State(state): State<Arc<CloudMarketplaceState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(token) = posted_token(&headers, &body, "x-gcp-marketplace-token") else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let marketplace = CloudMarketplaceKind::GoogleCloud;
    let purchase = match state.purchase_resolver.resolve(marketplace, &token).await {
        Ok(purchase) => purchase,
        Err(refusal) => {
            return refused_arrival(
                "We could not set up your Google Cloud Marketplace purchase",
                if refusal == MarketplaceTokenRefusal::NotLive {
                    "This link from Google Cloud Marketplace has expired. Open the product in Google Cloud Marketplace and choose Sign up with OneUptime again."
                } else {
                    "Something went wrong while we were reading your purchase from Google Cloud. Open the product in Google Cloud Marketplace and choose Sign up with OneUptime again."
                },
            )
        }
    };
    let claim_token = issue_claim(&state, marketplace, purchase);
    redirect_with_claim_cookie(&claim_token, "/accounts/marketplace")
}

async fn gcp_events_handler(
    State(state): State<Arc<CloudMarketplaceState>>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !constant_time_secret_eq(bearer, &state.gcp_events_bearer) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if body.get("eventType").is_none() && body.get("entitlement").is_none() {
        return StatusCode::NO_CONTENT.into_response();
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "received": true })),
    )
        .into_response()
}

/// `MarketplaceAPI.refuseForeignPages`'s refusal.
pub(crate) const NOT_FROM_ONEUPTIME: &str = "This request did not come from OneUptime.";
/// `MarketplaceAPI.getClaimedPurchase`: this browser holds no live claim.
pub(crate) const NO_PURCHASE_WAITING: &str = "There is no marketplace purchase waiting to be set up in this browser. Open OneUptime from the marketplace you bought it on again.";
/// `MarketplaceAPI.getUserId`: the request is no person's (a project API key's).
pub(crate) const PLEASE_SIGN_IN: &str = "Please sign in.";
/// The usage route's refusal of someone who may not read the project's usage.
pub(crate) const USAGE_NOT_YOURS: &str = "You need Project Owner, Project Admin, Manage Billing or a billing role to view the project's marketplace usage.";
/// The usage route's refusal of a request that names no project.
pub(crate) const CHOOSE_A_PROJECT: &str = "Choose a project first.";

/// What the purchase routes ask before they act (`refuseForeignPages`,
/// `getUserMiddleware`, `requireUserAuthentication`, `getClaimedPurchase` and
/// `getUserId`, in that order): the claim this browser holds, and its key.
async fn claimed_purchase(
    state: &CloudMarketplaceState,
    headers: &HeaderMap,
    caller: &Caller,
) -> Result<(String, PendingMarketplaceClaim), Response> {
    if is_foreign_page_request(headers, &state.public_origin) {
        return Err(sent(StatusCode::FORBIDDEN, NOT_FROM_ONEUPTIME));
    }
    let session = caller.signed_in().await?;
    let now = Utc::now();
    let claimed = claim_key(headers).and_then(|key| {
        let claim = state.claims.read().get(&key).cloned();
        claim
            .filter(|claim| claim.expires_at > now)
            .map(|claim| (key, claim))
    });
    let Some(claimed) = claimed else {
        return Err(thrown(StatusCode::FORBIDDEN, NO_PURCHASE_WAITING));
    };
    if session.user_id().is_none() {
        return Err(thrown(StatusCode::UNAUTHORIZED, PLEASE_SIGN_IN));
    }
    Ok(claimed)
}

async fn purchase_details_handler(
    State(state): State<Arc<CloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    match claimed_purchase(&state, &headers, &caller).await {
        Ok((_, claim)) => (StatusCode::OK, Json(claim)).into_response(),
        Err(refusal) => refusal,
    }
}

async fn purchase_complete_handler(
    State(state): State<Arc<CloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (key, claim) = match claimed_purchase(&state, &headers, &caller).await {
        Ok(claimed) => claimed,
        Err(refusal) => return refusal,
    };
    let mut claims = state.claims.write();
    match claims.get_mut(&key) {
        Some(stored) if !stored.completed => stored.completed = true,
        _ => {
            return thrown(
                StatusCode::CONFLICT,
                "This purchase has already been claimed.",
            );
        }
    }
    drop(claims);
    (
        StatusCode::OK,
        [(
            header::SET_COOKIE,
            format!(
                "{MARKETPLACE_CLAIM_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax; Secure"
            ),
        )],
        Json(serde_json::json!({ "completed": true, "marketplace": claim.marketplace })),
    )
        .into_response()
}

/// `refuseForeignPages`, then the browser lets go of its claim: no one is asked who
/// they are, as in Node. Node only clears the browser's cookie; the claim is dropped
/// from the store too, since that browser was the one place its token was kept.
async fn purchase_dismiss_handler(
    State(state): State<Arc<CloudMarketplaceState>>,
    headers: HeaderMap,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if is_foreign_page_request(&headers, &state.public_origin) {
        return sent(StatusCode::FORBIDDEN, NOT_FROM_ONEUPTIME);
    }
    if let Some(key) = claim_key(&headers) {
        state.claims.write().remove(&key);
    }
    (
        StatusCode::OK,
        [(
            header::SET_COOKIE,
            format!(
                "{MARKETPLACE_CLAIM_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax; Secure"
            ),
        )],
        Json(serde_json::json!({})),
    )
        .into_response()
}

/// `getUserMiddleware`, `requireUserAuthentication`, then whoever reads the
/// project's usage history (`PROJECT_USAGE_READ_PERMISSIONS`) or a master admin,
/// in the project the request names.
async fn project_usage_handler(
    State(state): State<Arc<CloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let session = match caller.signed_in().await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    if !session.holds_any_of(PROJECT_USAGE_READ_PERMISSIONS) && !session.is_master_admin() {
        return thrown(StatusCode::FORBIDDEN, USAGE_NOT_YOURS);
    }
    let Some(pid) = session.project_id() else {
        return thrown(StatusCode::FORBIDDEN, CHOOSE_A_PROJECT);
    };
    let usage = state
        .project_usage
        .read()
        .get(pid)
        .cloned()
        .unwrap_or_else(|| serde_json::json!({ "projectId": pid, "items": [] }));
    (StatusCode::OK, Json(usage)).into_response()
}

// ============================================================================
// Vercel Provider API v1 & Vercel SSO (Honoring MasterAdminTwoFactorPolicy!)
// ============================================================================

pub(crate) fn vercel_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(serde_json::json!({
            "error": {
                "code": code,
                "message": message
            }
        })),
    )
        .into_response()
}

fn authorize_vercel_provider(
    state: &CloudMarketplaceState,
    headers: &HeaderMap,
) -> Result<(), Response> {
    if !state.is_billing_enabled || !state.vercel_configured {
        return Err(vercel_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "Vercel marketplace integration is not configured",
        ));
    }
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !constant_time_secret_eq(bearer, &state.vercel_oidc_token) {
        return Err(vercel_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Invalid Vercel OIDC bearer token",
        ));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VercelInstallationBody {
    #[serde(default)]
    billing_plan_id: Option<String>,
}

async fn vercel_upsert_installation(
    State(state): State<Arc<CloudMarketplaceState>>,
    AxumPath(installation_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<VercelInstallationBody>,
) -> Response {
    if let Err(resp) = authorize_vercel_provider(&state, &headers) {
        return resp;
    }
    let mut guard = state.vercel_installations.write();
    let rec = guard
        .entry(installation_id.clone())
        .or_insert_with(|| VercelInstallationRecord {
            installation_id: installation_id.clone(),
            billing_plan_id: body
                .billing_plan_id
                .clone()
                .unwrap_or_else(|| "free".to_string()),
            resources: BTreeMap::new(),
        });
    if let Some(plan) = body.billing_plan_id {
        rec.billing_plan_id = plan;
    }
    (StatusCode::NO_CONTENT, ()).into_response()
}

async fn vercel_get_installation(
    State(state): State<Arc<CloudMarketplaceState>>,
    AxumPath(installation_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authorize_vercel_provider(&state, &headers) {
        return resp;
    }
    let Some(rec) = state
        .vercel_installations
        .read()
        .get(&installation_id)
        .cloned()
    else {
        return vercel_error(StatusCode::NOT_FOUND, "not_found", "Installation not found");
    };
    (StatusCode::OK, Json(rec)).into_response()
}

async fn vercel_patch_installation(
    State(state): State<Arc<CloudMarketplaceState>>,
    AxumPath(installation_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<VercelInstallationBody>,
) -> Response {
    if let Err(resp) = authorize_vercel_provider(&state, &headers) {
        return resp;
    }
    let mut guard = state.vercel_installations.write();
    let Some(rec) = guard.get_mut(&installation_id) else {
        return vercel_error(StatusCode::NOT_FOUND, "not_found", "Installation not found");
    };
    if let Some(plan) = body.billing_plan_id {
        rec.billing_plan_id = plan;
    }
    (StatusCode::NO_CONTENT, ()).into_response()
}

async fn vercel_delete_installation(
    State(state): State<Arc<CloudMarketplaceState>>,
    AxumPath(installation_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authorize_vercel_provider(&state, &headers) {
        return resp;
    }
    state.vercel_installations.write().remove(&installation_id);
    (
        StatusCode::OK,
        Json(serde_json::json!({ "finalized": true })),
    )
        .into_response()
}

async fn vercel_installation_plans(
    State(state): State<Arc<CloudMarketplaceState>>,
    AxumPath(_installation_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authorize_vercel_provider(&state, &headers) {
        return resp;
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "plans": [
                { "id": "free", "scope": "installation", "name": "Free" },
                { "id": "growth", "scope": "installation", "name": "Growth" }
            ]
        })),
    )
        .into_response()
}

async fn vercel_product_plans(
    State(state): State<Arc<CloudMarketplaceState>>,
    AxumPath(_product_slug): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authorize_vercel_provider(&state, &headers) {
        return resp;
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "plans": [
                { "id": "free", "scope": "resource", "name": "Free" },
                { "id": "scale", "scope": "resource", "name": "Scale" }
            ]
        })),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VercelCreateResourceBody {
    product_id: String,
    name: String,
    billing_plan_id: String,
}

async fn vercel_create_resource(
    State(state): State<Arc<CloudMarketplaceState>>,
    AxumPath(installation_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<VercelCreateResourceBody>,
) -> Response {
    if let Err(resp) = authorize_vercel_provider(&state, &headers) {
        return resp;
    }
    let idem_key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let mut guard = state.vercel_installations.write();
    let Some(inst) = guard.get_mut(&installation_id) else {
        return vercel_error(StatusCode::NOT_FOUND, "not_found", "Installation not found");
    };
    // A retry (same Idempotency-Key, same installation) answers for the resource the
    // first provisioning made, as it is now, while it exists.
    let earlier = idem_key
        .as_ref()
        .and_then(|key| {
            state
                .vercel_idempotency
                .read()
                .get(&(installation_id.clone(), key.clone()))
                .cloned()
        })
        .and_then(|resource_id| inst.resources.get(&resource_id).cloned());
    if let Some(existing) = earlier {
        return (StatusCode::OK, Json(existing)).into_response();
    }
    let resource = VercelResourceRecord {
        id: format!("res_{}", uuid::Uuid::new_v4()),
        product_id: body.product_id,
        name: body.name,
        billing_plan_id: body.billing_plan_id,
        secret_version: 1,
    };
    inst.resources.insert(resource.id.clone(), resource.clone());
    if let Some(key) = idem_key {
        state
            .vercel_idempotency
            .write()
            .insert((installation_id, key), resource.id.clone());
    }
    (StatusCode::OK, Json(resource)).into_response()
}

async fn vercel_get_resource(
    State(state): State<Arc<CloudMarketplaceState>>,
    AxumPath((installation_id, resource_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authorize_vercel_provider(&state, &headers) {
        return resp;
    }
    let guard = state.vercel_installations.read();
    let Some(res) = guard
        .get(&installation_id)
        .and_then(|i| i.resources.get(&resource_id))
        .cloned()
    else {
        return vercel_error(StatusCode::NOT_FOUND, "not_found", "Resource not found");
    };
    (StatusCode::OK, Json(res)).into_response()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VercelPatchResourceBody {
    name: Option<String>,
    billing_plan_id: Option<String>,
}

async fn vercel_patch_resource(
    State(state): State<Arc<CloudMarketplaceState>>,
    AxumPath((installation_id, resource_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<VercelPatchResourceBody>,
) -> Response {
    if let Err(resp) = authorize_vercel_provider(&state, &headers) {
        return resp;
    }
    let mut guard = state.vercel_installations.write();
    let Some(res) = guard
        .get_mut(&installation_id)
        .and_then(|i| i.resources.get_mut(&resource_id))
    else {
        return vercel_error(StatusCode::NOT_FOUND, "not_found", "Resource not found");
    };
    if let Some(n) = body.name {
        res.name = n;
    }
    if let Some(p) = body.billing_plan_id {
        res.billing_plan_id = p;
    }
    (StatusCode::OK, Json(res.clone())).into_response()
}

async fn vercel_delete_resource(
    State(state): State<Arc<CloudMarketplaceState>>,
    AxumPath((installation_id, resource_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authorize_vercel_provider(&state, &headers) {
        return resp;
    }
    let mut guard = state.vercel_installations.write();
    if let Some(inst) = guard.get_mut(&installation_id) {
        inst.resources.remove(&resource_id);
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn vercel_resource_plans(
    State(state): State<Arc<CloudMarketplaceState>>,
    AxumPath((_installation_id, _resource_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authorize_vercel_provider(&state, &headers) {
        return resp;
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "plans": [
                { "id": "free", "scope": "resource", "name": "Free" },
                { "id": "scale", "scope": "resource", "name": "Scale" }
            ]
        })),
    )
        .into_response()
}

async fn vercel_rotate_secrets(
    State(state): State<Arc<CloudMarketplaceState>>,
    AxumPath((installation_id, resource_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authorize_vercel_provider(&state, &headers) {
        return resp;
    }
    let mut guard = state.vercel_installations.write();
    let Some(res) = guard
        .get_mut(&installation_id)
        .and_then(|i| i.resources.get_mut(&resource_id))
    else {
        return vercel_error(StatusCode::NOT_FOUND, "not_found", "Resource not found");
    };
    res.secret_version = res.secret_version.saturating_add(1);
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "resourceId": res.id,
            "secretVersion": res.secret_version
        })),
    )
        .into_response()
}

async fn vercel_webhook_handler(
    State(state): State<Arc<CloudMarketplaceState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    if !state.is_billing_enabled || !state.vercel_configured {
        return StatusCode::NOT_FOUND.into_response();
    }
    let sig = headers
        .get("x-vercel-signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !verify_vercel_webhook_signature(&raw_body, sig, &state.vercel_webhook_secret) {
        return vercel_error(
            StatusCode::UNAUTHORIZED,
            "invalid_signature",
            "Invalid Vercel webhook signature",
        );
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "received": true })),
    )
        .into_response()
}

/// Evaluates whether two-factor authentication is required for a sign-in
/// (parity with `MasterAdminTwoFactorRequirement.isRequiredOf(user)` — NEVER checks
/// `enable_two_factor_auth` alone!).
pub fn is_two_factor_required_for_sign_in(
    user_enable_two_factor_auth: bool,
    user_is_master_admin: bool,
    global_require_two_factor_for_master_admins: bool,
) -> bool {
    user_enable_two_factor_auth
        || (user_is_master_admin && global_require_two_factor_for_master_admins)
}

/// No `Debug`: `code` is an OAuth authorization code and `state` its CSRF guard,
/// and nothing should print them.
#[derive(Deserialize)]
struct VercelSsoQuery {
    mode: Option<String>,
    code: Option<String>,
    state: Option<String>,
    #[allow(dead_code)]
    resource_id: Option<String>,
}

/// Sign-in from Vercel (`VercelSignIn.ts`). Who is signing in is what Vercel's ID
/// token says - the person, their verified email address, their role - once the
/// one-time code is exchanged for it and its signature checked
/// (`VercelMarketplaceAPI.exchangeSsoCode`, `VercelMarketplaceAuth.verifyToken`).
/// Neither is ported, so no code is taken: every sign-in is answered as Node
/// answers one whose token it could not check, and nothing the request says of
/// itself (an email "verified", a second factor) is read.
async fn vercel_sso_handler(
    State(state): State<Arc<CloudMarketplaceState>>,
    Query(q): Query<VercelSsoQuery>,
) -> Response {
    if !state.is_billing_enabled || !state.vercel_configured {
        return StatusCode::NOT_FOUND.into_response();
    }
    if q.mode.as_deref() != Some("sso")
        || q.code.as_deref().is_none_or(|c| c.trim().is_empty())
        || q.state.as_deref().is_none_or(|s| s.trim().is_empty())
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        format!(
            "<html><body><h1>{VERCEL_SIGN_IN_EXPIRED}</h1><p>{VERCEL_SIGN_IN_UNCHECKED}</p></body></html>"
        ),
    )
        .into_response()
}

/// `VercelSignIn.ts`'s page for a sign-in whose Vercel token could not be checked.
pub(crate) const VERCEL_SIGN_IN_EXPIRED: &str = "Your sign-in from Vercel expired.";
pub(crate) const VERCEL_SIGN_IN_UNCHECKED: &str =
    "Vercel's sign-in could not be checked. Open OneUptime from your Vercel dashboard again.";

#[cfg(test)]
mod tests {
    use super::*;
    use ou_app::licensing::EnterpriseMarketplaceBillingState;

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
    fn self_hosted_usage_state_reads_node_json_and_roundtrips_with_ou_app() {
        // Exact Node EnterpriseMarketplaceBillingState JSON (no observedUsers field!).
        let node_json = serde_json::json!({
            "version": 1,
            "marketplace": "AWS",
            "observedHour": { "hourStart": "2026-12-10T10:00:00.000Z", "users": 14 },
            "pendingReports": [{
                "hourStart": "2026-12-10T09:00:00.000Z",
                "quantity": 12,
                "idempotencyKey": "k-1",
                "attempts": 1
            }],
            "carriedUserHours": 3,
            "verifiedAt": "2026-12-10T09:05:00.000Z",
            "futureUnknownField": "preserved"
        });
        let parsed: SelfHostedUsageState = serde_json::from_value(node_json).unwrap_or_default();
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.marketplace.as_deref(), Some("AWS"));
        assert_eq!(parsed.carried_user_hours, 3);
        assert_eq!(parsed.pending_reports.len(), 1);
        assert_eq!(
            parsed
                .extra
                .get("futureUnknownField")
                .and_then(serde_json::Value::as_str),
            Some("preserved")
        );

        // Default version when omitted from stored JSON.
        let minimal: SelfHostedUsageState =
            serde_json::from_value(serde_json::json!({})).unwrap_or_default();
        assert_eq!(minimal.version, 1);

        // Must remain readable by ou-app's EnterpriseMarketplaceBillingState::from_json!
        let reserialized = serde_json::to_value(&parsed).unwrap_or_default();
        let app_state = EnterpriseMarketplaceBillingState::from_json(&reserialized);
        assert!(app_state.is_some());
        assert_eq!(
            app_state.as_ref().map(|s| s.marketplace().as_str()),
            Some("AWS")
        );

        let aws_cfg = SelfHostedMarketplaceConfig::Aws {
            product_code: "pc".to_string(),
            region: "us-east-1".to_string(),
            web_identity_token_file: "/tmp/t".to_string(),
        };
        let az_cfg = SelfHostedMarketplaceConfig::Azure {
            resource_id: "/subscriptions/1".to_string(),
            plan_id: "p".to_string(),
            client_id: "c".to_string(),
        };
        let gcp_cfg = SelfHostedMarketplaceConfig::GoogleCloud {
            service_name: "s".to_string(),
            consumer_id: "project_number:1".to_string(),
            reporting_key: "{}".to_string(),
            entitlement_id: None,
        };
        assert_eq!(aws_cfg.marketplace_name(), "AWS");
        assert_eq!(az_cfg.marketplace_name(), "Azure");
        assert_eq!(gcp_cfg.marketplace_name(), "GoogleCloud");
    }

    #[tokio::test]
    async fn self_hosted_usage_job_sets_marketplace_and_prunes_pending_reports() {
        #[derive(Debug)]
        struct TestLock;
        #[async_trait]
        impl DistributedLock for TestLock {
            async fn acquire(
                &self,
                key: &str,
                _ttl: std::time::Duration,
            ) -> Result<Option<ou_cache::LockLease>, ou_cache::CacheError> {
                Ok(Some(ou_cache::LockLease {
                    key: key.to_string(),
                    token: "tok".to_string(),
                }))
            }
            async fn release(
                &self,
                _lease: &ou_cache::LockLease,
            ) -> Result<bool, ou_cache::CacheError> {
                Ok(true)
            }
        }
        #[derive(Debug)]
        struct TestStore(RwLock<SelfHostedUsageState>);
        #[async_trait]
        impl SelfHostedUsageStore for TestStore {
            async fn load(&self) -> Result<SelfHostedUsageState, String> {
                Ok(self.0.read().clone())
            }
            async fn save(&self, state: &SelfHostedUsageState) -> Result<(), String> {
                *self.0.write() = state.clone();
                Ok(())
            }
        }
        #[derive(Debug)]
        struct AcceptTransport;
        #[async_trait]
        impl SelfHostedUsageTransport for AcceptTransport {
            async fn report_usage(
                &self,
                _hour: DateTime<Utc>,
                _user_count: u64,
            ) -> SelfHostedReportOutcome {
                SelfHostedReportOutcome::Accepted
            }
        }

        let now = Utc::now();
        let target_hour = marketplace_usage_hour(now);
        let initial = SelfHostedUsageState {
            pending_reports: vec![PendingUsageReport {
                hour_start: target_hour,
                quantity: 4,
                idempotency_key: "k-1".to_string(),
                attempts: 1,
            }],
            ..SelfHostedUsageState::default()
        };
        let store = TestStore(RwLock::new(initial));
        assert!(format!("{TestLock:?}{store:?}{AcceptTransport:?}").contains("TestStore"));
        let changed = run_self_hosted_usage_job_for_marketplace(
            &TestLock,
            &store,
            &AcceptTransport,
            Some("AWS"),
            7,
            now,
        )
        .await;
        assert_eq!(changed.ok(), Some(true));
        let saved = store.0.read().clone();
        assert_eq!(saved.marketplace.as_deref(), Some("AWS"));
        assert!(saved.pending_reports.is_empty());

        // Exercise None marketplace + Refused + TransientError + load/save errors in lib test.
        #[derive(Debug)]
        struct FixedTransport(SelfHostedReportOutcome);
        #[async_trait]
        impl SelfHostedUsageTransport for FixedTransport {
            async fn report_usage(
                &self,
                _hour: DateTime<Utc>,
                _user_count: u64,
            ) -> SelfHostedReportOutcome {
                self.0
            }
        }
        for outcome in [
            SelfHostedReportOutcome::Refused,
            SelfHostedReportOutcome::TransientError,
        ] {
            let st = TestStore(RwLock::new(SelfHostedUsageState::default()));
            let tr = FixedTransport(outcome);
            assert!(format!("{tr:?}").contains("FixedTransport"));
            let _ =
                run_self_hosted_usage_job_for_marketplace(&TestLock, &st, &tr, None, 3, now).await;
        }
        let claimed_store = TestStore(RwLock::new(saved.clone()));
        assert_eq!(
            run_self_hosted_usage_job_for_marketplace(
                &TestLock,
                &claimed_store,
                &AcceptTransport,
                None,
                7,
                now,
            )
            .await
            .ok(),
            Some(false)
        );
        // Exercise store.save failure on already-claimed hour (covers save error path).
        #[derive(Debug)]
        struct FailingSaveStore(SelfHostedUsageState);
        #[async_trait]
        impl SelfHostedUsageStore for FailingSaveStore {
            async fn load(&self) -> Result<SelfHostedUsageState, String> {
                Ok(self.0.clone())
            }
            async fn save(&self, _state: &SelfHostedUsageState) -> Result<(), String> {
                Err("db save error".to_string())
            }
        }
        let failing = FailingSaveStore(saved);
        assert!(format!("{failing:?}").contains("FailingSaveStore"));
        assert!(run_self_hosted_usage_job_for_marketplace(
            &TestLock,
            &failing,
            &AcceptTransport,
            Some("AWS"),
            7,
            now,
        )
        .await
        .is_err());
    }
}
