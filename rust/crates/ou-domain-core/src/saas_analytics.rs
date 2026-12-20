//! Server-side product analytics (PostHog), outbound marketing conversion events
//! (`MarketingEvent` queue), and Google Analytics Measurement Protocol (`#14695`, `#15568`).
//!
//! Direct port of Node's:
//! - `Common/Server/Utils/ProductAnalytics.ts`
//! - `Common/Server/Utils/Marketing/MarketingEventUtil.ts`
//! - `Common/Server/Utils/Marketing/GoogleAnalyticsMeasurementProtocol.ts`
//! - `Common/Server/Services/ProjectMilestoneService.ts` (milestone recording + `activation/*` events)
//! - `Common/Server/Services/{User,Project,Monitor,Incident,StatusPage,OnCallDutyPolicy,TeamMember}Service.ts`
//! - `Common/Server/Utils/OnCall/OnCallTestPageEvents.ts`
//!
//! All outbound analytics calls are fire-and-forget and never fail or block the
//! commercial request path (sign-up, project create, plan change, Stripe webhook).

use crate::welcome_checklist::{parse_welcome_checklist_state, to_welcome_checklist_state_json};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_auth::attribution::SignUpAttribution;
use ou_billing::{SubscriptionPlan, SubscriptionPlans};
use ou_config::EnvSource;
use ou_db_pg::{
    DbError, HookContext, HookRegistryError, ModelHooks, OnCreate, PgHookRegistry, PgRow,
};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::queues::QueueName;
use reqwest::Client;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Outbound HTTP timeout for PostHog / Google Analytics Measurement Protocol calls.
const ANALYTICS_HTTP_TIMEOUT: Duration = Duration::from_secs(15);

/// Marketing event schema version (`MARKETING_EVENT_SCHEMA_VERSION`).
pub const MARKETING_EVENT_SCHEMA_VERSION: i64 = 1;

/// Marketing webhook delivery attempts (`DELIVERY_ATTEMPTS` in `MarketingEventUtil.ts`).
pub const MARKETING_EVENT_DELIVERY_ATTEMPTS: i32 = 5;

/// Google Analytics measurement ID (`GOOGLE_ANALYTICS_MEASUREMENT_ID`).
pub const GOOGLE_ANALYTICS_MEASUREMENT_ID: &str = "G-76XZF1WF3Z";

/// Google Analytics Measurement Protocol endpoint (`GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_URL`).
pub const GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_URL: &str =
    "https://www.google-analytics.com/mp/collect";

/// Maximum length of a standard GA4 parameter value (`MAX_PARAMETER_VALUE_LENGTH`).
const MAX_GA_PARAMETER_VALUE_LENGTH: usize = 100;

/// Google Ads click IDs that imply `google / cpc` when no UTMs are present.
const GOOGLE_AD_CLICK_ID_KEYS: &[&str] = &["gclid", "gbraid", "wbraid"];

/// Shared UTM/GAD wire-key -> DB property-key table (`UtmWireKeyToPropertyKey`).
pub const UTM_WIRE_TO_PROPERTY: &[(&str, &str)] = &[
    ("utm_source", "utmSource"),
    ("utm_medium", "utmMedium"),
    ("utm_campaign", "utmCampaign"),
    ("utm_term", "utmTerm"),
    ("utm_content", "utmContent"),
    ("utm_id", "utmId"),
    ("utm_source_platform", "utmSourcePlatform"),
    ("utm_creative_format", "utmCreativeFormat"),
    ("utm_marketing_tactic", "utmMarketingTactic"),
    ("gad_source", "gadSource"),
    ("gad_campaignid", "gadCampaignId"),
];

/// Campaign columns mapped to GA4 `campaign_details` parameter names.
const GA_CAMPAIGN_DETAILS_PARAMS: &[(&str, &str)] = &[
    ("utmSource", "source"),
    ("utmMedium", "medium"),
    ("utmCampaign", "campaign"),
    ("utmId", "campaign_id"),
    ("utmTerm", "term"),
    ("utmContent", "content"),
];

/// Canonical marketing event types (`MarketingEventType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketingEventType {
    /// `sign_up`
    SignUp,
    /// `subscription_started`
    SubscriptionStarted,
    /// `subscription_upgraded`
    SubscriptionUpgraded,
    /// `subscription_downgraded`
    SubscriptionDowngraded,
    /// `first_payment`
    FirstPayment,
    /// `subscription_ended`
    SubscriptionEnded,
    /// `enterprise_license_issued`
    EnterpriseLicenseIssued,
}

impl MarketingEventType {
    /// Exact wire string (`MarketingEventType`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SignUp => "sign_up",
            Self::SubscriptionStarted => "subscription_started",
            Self::SubscriptionUpgraded => "subscription_upgraded",
            Self::SubscriptionDowngraded => "subscription_downgraded",
            Self::FirstPayment => "first_payment",
            Self::SubscriptionEnded => "subscription_ended",
            Self::EnterpriseLicenseIssued => "enterprise_license_issued",
        }
    }
}

/// Visitor attribution columns carried by `User` and `Project` (`AttributionSource`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AttributionRow {
    /// `utmSource`
    pub utm_source: Option<String>,
    /// `utmMedium`
    pub utm_medium: Option<String>,
    /// `utmCampaign`
    pub utm_campaign: Option<String>,
    /// `utmTerm`
    pub utm_term: Option<String>,
    /// `utmContent`
    pub utm_content: Option<String>,
    /// `utmId`
    pub utm_id: Option<String>,
    /// `utmSourcePlatform`
    pub utm_source_platform: Option<String>,
    /// `utmCreativeFormat`
    pub utm_creative_format: Option<String>,
    /// `utmMarketingTactic`
    pub utm_marketing_tactic: Option<String>,
    /// `gadSource`
    pub gad_source: Option<String>,
    /// `gadCampaignId`
    pub gad_campaign_id: Option<String>,
    /// `utmUrl`
    pub utm_url: Option<String>,
    /// `clickIds` JSON object
    pub click_ids: Map<String, Value>,
    /// `firstTouchAttribution` JSON object
    pub first_touch_attribution: Map<String, Value>,
}

impl AttributionRow {
    /// Extracts attribution columns from a `PgRow` (`User` or `Project`).
    pub fn from_pg_row(row: &PgRow) -> Self {
        let str_col = |key: &str| {
            row.get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };
        let obj_col = |key: &str| {
            row.get(key)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
        };
        Self {
            utm_source: str_col("utmSource"),
            utm_medium: str_col("utmMedium"),
            utm_campaign: str_col("utmCampaign"),
            utm_term: str_col("utmTerm"),
            utm_content: str_col("utmContent"),
            utm_id: str_col("utmId"),
            utm_source_platform: str_col("utmSourcePlatform"),
            utm_creative_format: str_col("utmCreativeFormat"),
            utm_marketing_tactic: str_col("utmMarketingTactic"),
            gad_source: str_col("gadSource"),
            gad_campaign_id: str_col("gadCampaignId"),
            utm_url: str_col("utmUrl"),
            click_ids: obj_col("clickIds"),
            first_touch_attribution: obj_col("firstTouchAttribution"),
        }
    }

    /// Converts `ou-auth`'s [`SignUpAttribution`] into an [`AttributionRow`].
    pub fn from_sign_up_attribution(attr: &SignUpAttribution) -> Self {
        let non_empty =
            |v: &Option<String>| v.as_deref().filter(|s| !s.is_empty()).map(String::from);
        Self {
            utm_source: non_empty(&attr.utm.utm_source),
            utm_medium: non_empty(&attr.utm.utm_medium),
            utm_campaign: non_empty(&attr.utm.utm_campaign),
            utm_term: non_empty(&attr.utm.utm_term),
            utm_content: non_empty(&attr.utm.utm_content),
            utm_id: non_empty(&attr.utm.utm_id),
            utm_source_platform: non_empty(&attr.utm.utm_source_platform),
            utm_creative_format: non_empty(&attr.utm.utm_creative_format),
            utm_marketing_tactic: non_empty(&attr.utm.utm_marketing_tactic),
            gad_source: non_empty(&attr.utm.gad_source),
            gad_campaign_id: non_empty(&attr.utm.gad_campaign_id),
            utm_url: non_empty(&attr.utm.utm_url),
            click_ids: attr.click_ids.clone().unwrap_or_default(),
            first_touch_attribution: attr.first_touch.clone().unwrap_or_default(),
        }
    }

    /// Reads an attribution property by its camelCase DB column name.
    pub fn property(&self, property_key: &str) -> Option<&str> {
        let val = match property_key {
            "utmSource" => self.utm_source.as_deref(),
            "utmMedium" => self.utm_medium.as_deref(),
            "utmCampaign" => self.utm_campaign.as_deref(),
            "utmTerm" => self.utm_term.as_deref(),
            "utmContent" => self.utm_content.as_deref(),
            "utmId" => self.utm_id.as_deref(),
            "utmSourcePlatform" => self.utm_source_platform.as_deref(),
            "utmCreativeFormat" => self.utm_creative_format.as_deref(),
            "utmMarketingTactic" => self.utm_marketing_tactic.as_deref(),
            "gadSource" => self.gad_source.as_deref(),
            "gadCampaignId" => self.gad_campaign_id.as_deref(),
            "utmUrl" => self.utm_url.as_deref(),
            _ => None,
        };
        val.filter(|s| !s.is_empty())
    }

    /// Snake-case campaign properties for PostHog / marketing event `data`
    /// (`utmAnalyticsProperties`).
    pub fn utm_analytics_properties(&self) -> Map<String, Value> {
        let mut props = Map::new();
        for &(wire_key, prop_key) in UTM_WIRE_TO_PROPERTY {
            props.insert(
                wire_key.to_string(),
                Value::String(self.property(prop_key).unwrap_or_default().to_string()),
            );
        }
        props
    }

    /// Outbound `MarketingEvent.attribution` object (`MarketingEventUtil.buildAttribution`).
    pub fn to_marketing_attribution(&self) -> Value {
        let mut obj = Map::new();
        obj.insert(
            "clickIds".to_string(),
            Value::Object(self.click_ids.clone()),
        );
        obj.insert(
            "firstTouch".to_string(),
            Value::Object(self.first_touch_attribution.clone()),
        );
        for &(_, prop_key) in UTM_WIRE_TO_PROPERTY {
            if let Some(val) = self.property(prop_key) {
                obj.insert(prop_key.to_string(), Value::String(val.to_string()));
            }
        }
        if let Some(url) = self.property("utmUrl") {
            obj.insert("utmUrl".to_string(), Value::String(url.to_string()));
        }
        Value::Object(obj)
    }

    /// Loads `AttributionRow` columns from a SQL row containing the attribution `SELECT` columns.
    pub fn from_sql_row(row: &sqlx::postgres::PgRow) -> Self {
        let get_str = |col: &str| {
            row.try_get::<Option<String>, _>(col)
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
        };
        let get_obj = |col: &str| {
            row.try_get::<Option<Value>, _>(col)
                .ok()
                .flatten()
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default()
        };
        Self {
            utm_source: get_str("utmSource"),
            utm_medium: get_str("utmMedium"),
            utm_campaign: get_str("utmCampaign"),
            utm_term: get_str("utmTerm"),
            utm_content: get_str("utmContent"),
            utm_id: get_str("utmId"),
            utm_source_platform: get_str("utmSourcePlatform"),
            utm_creative_format: get_str("utmCreativeFormat"),
            utm_marketing_tactic: get_str("utmMarketingTactic"),
            gad_source: get_str("gadSource"),
            gad_campaign_id: get_str("gadCampaignId"),
            utm_url: get_str("utmUrl"),
            click_ids: get_obj("clickIds"),
            first_touch_attribution: get_obj("firstTouchAttribution"),
        }
    }
}

/// SHA-256 hex digest of trimmed, lowercased email (`Attribution.hashEmail`).
pub fn hash_email(email: Option<&str>) -> Option<String> {
    let normalized = email?.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }
    Some(hex::encode(Sha256::digest(normalized.as_bytes())))
}

/// Builds a `MarketingEvent` JSON payload matching `MarketingEventUtil.buildEvent`.
pub fn build_marketing_event(
    event_type: MarketingEventType,
    event_id: &str,
    occurred_at: DateTime<Utc>,
    email: Option<&str>,
    attribution: Option<&AttributionRow>,
    data: Map<String, Value>,
) -> Value {
    let clean_email = email.map(str::trim).filter(|s| !s.is_empty());
    let email_hash = hash_email(clean_email);
    let default_attr = AttributionRow::default();
    let attr_value = attribution
        .unwrap_or(&default_attr)
        .to_marketing_attribution();

    let mut obj = Map::new();
    obj.insert(
        "schemaVersion".to_string(),
        json!(MARKETING_EVENT_SCHEMA_VERSION),
    );
    obj.insert("eventId".to_string(), Value::String(event_id.to_string()));
    obj.insert(
        "eventType".to_string(),
        Value::String(event_type.as_str().to_string()),
    );
    obj.insert(
        "occurredAt".to_string(),
        Value::String(occurred_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
    );
    if let Some(addr) = clean_email {
        obj.insert("email".to_string(), Value::String(addr.to_string()));
    }
    if let Some(digest) = email_hash {
        obj.insert("emailHash".to_string(), Value::String(digest));
    }
    obj.insert("attribution".to_string(), attr_value);
    obj.insert("data".to_string(), Value::Object(data));
    Value::Object(obj)
}

fn analytics_http_client() -> Client {
    ou_http_kit::trusting_process_roots(Client::builder())
        .timeout(ANALYTICS_HTTP_TIMEOUT)
        .build()
        .unwrap_or_else(|_| {
            ou_http_kit::trusting_process_roots(Client::builder())
                .build()
                .unwrap_or_default()
        })
}

// ============================================================================
// 1. Server-Side Product Analytics (PostHog)
// ============================================================================

/// Configuration for [`ProductAnalyticsClient`].
#[derive(Clone, Default)]
pub struct ProductAnalyticsConfig {
    /// PostHog API key (`ANALYTICS_KEY`).
    pub api_key: Option<String>,
    /// PostHog host URL (`ANALYTICS_HOST`, e.g. `https://app.posthog.com`).
    pub host: Option<String>,
}

impl fmt::Debug for ProductAnalyticsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProductAnalyticsConfig")
            .field("has_api_key", &self.api_key.is_some())
            .field("host", &self.host)
            .finish()
    }
}

impl ProductAnalyticsConfig {
    /// Reads `ANALYTICS_KEY` and `ANALYTICS_HOST` via `EnvSource`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            api_key: env.get_non_empty("ANALYTICS_KEY"),
            host: env.get_non_empty("ANALYTICS_HOST"),
        }
    }

    /// Whether both `ANALYTICS_KEY` and `ANALYTICS_HOST` are configured.
    pub fn is_configured(&self) -> bool {
        self.api_key
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            && self.host.as_deref().is_some_and(|s| !s.trim().is_empty())
    }
}

/// One event submitted to PostHog `/capture/` (`ProductAnalytics.capture`).
#[derive(Debug, Clone)]
pub struct ProductAnalyticsEvent {
    /// Event name (e.g. `"server/user_created"`, `"activation/first_monitor_created"`).
    pub event: String,
    /// PostHog distinct ID (user email).
    pub distinct_id: String,
    /// Event properties (`source: "oneuptime-server"` is automatically added).
    pub properties: Map<String, Value>,
    /// Optional deduplication key hashed into a deterministic RFC 9562 v8 UUID.
    pub deduplication_key: Option<String>,
    /// Optional event timestamp (ISO 8601 UTC).
    pub timestamp: Option<DateTime<Utc>>,
}

/// Server-side PostHog capture client (`ProductAnalytics.ts`).
#[derive(Clone)]
pub struct ProductAnalyticsClient {
    config: ProductAnalyticsConfig,
    http: Client,
}

impl fmt::Debug for ProductAnalyticsClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProductAnalyticsClient")
            .field("config", &self.config)
            .finish()
    }
}

impl Default for ProductAnalyticsClient {
    fn default() -> Self {
        Self::new(ProductAnalyticsConfig::default())
    }
}

impl ProductAnalyticsClient {
    /// Creates a new client from `config`.
    pub fn new(config: ProductAnalyticsConfig) -> Self {
        Self {
            config,
            http: analytics_http_client(),
        }
    }

    /// Creates a new client reading `ANALYTICS_KEY` and `ANALYTICS_HOST` from `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self::new(ProductAnalyticsConfig::from_env(env))
    }

    /// Whether server-side product analytics is configured.
    pub fn is_configured(&self) -> bool {
        self.config.is_configured()
    }

    /// Deterministic RFC 9562 v8 UUID from `key` (`ProductAnalytics.getDeterministicUuid`).
    pub fn deterministic_uuid(key: &str) -> String {
        let digest = Sha256::digest(key.as_bytes());
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        // Version 8 (RFC 9562 custom layout) and RFC 4122 variant.
        bytes[6] = (bytes[6] & 0x0f) | 0x80;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        let hex = hex::encode(bytes);
        format!(
            "{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..32]
        )
    }

    /// Builds the PostHog `/capture/` request URL and JSON body.
    pub fn build_capture_request(&self, event: &ProductAnalyticsEvent) -> Option<(String, Value)> {
        if !self.is_configured() || event.distinct_id.trim().is_empty() {
            return None;
        }
        let api_key = self.config.api_key.as_deref()?;
        let host = self.config.host.as_deref()?.trim().trim_end_matches('/');
        if host.is_empty() {
            return None;
        }
        let url = format!("{host}/capture/");
        let mut properties = Map::new();
        properties.insert(
            "source".to_string(),
            Value::String("oneuptime-server".to_string()),
        );
        for (k, v) in &event.properties {
            properties.insert(k.clone(), v.clone());
        }
        let mut body = Map::new();
        body.insert("api_key".to_string(), Value::String(api_key.to_string()));
        body.insert("event".to_string(), Value::String(event.event.clone()));
        body.insert(
            "distinct_id".to_string(),
            Value::String(event.distinct_id.clone()),
        );
        if let Some(dedup) = event.deduplication_key.as_deref().filter(|s| !s.is_empty()) {
            body.insert(
                "uuid".to_string(),
                Value::String(Self::deterministic_uuid(dedup)),
            );
        }
        if let Some(ts) = event.timestamp {
            body.insert(
                "timestamp".to_string(),
                Value::String(ts.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
        body.insert("properties".to_string(), Value::Object(properties));
        Some((url, Value::Object(body)))
    }

    /// Sends one event synchronously to PostHog `/capture/`.
    pub async fn send_capture(&self, event: &ProductAnalyticsEvent) -> Result<bool, String> {
        let Some((url, body)) = self.build_capture_request(event) else {
            return Ok(false);
        };
        let resp = self
            .http
            .post(&url)
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|err| format!("ProductAnalytics capture failed for {}: {err}", event.event))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            let snippet: String = text.chars().take(200).collect();
            return Err(format!(
                "ProductAnalytics capture failed for event {}: HTTP {} {}",
                event.event,
                status.as_u16(),
                snippet
            ));
        }
        Ok(true)
    }

    /// Fire-and-forget capture (`ProductAnalytics.capture`). Never blocks or fails the caller.
    pub fn capture(&self, event: ProductAnalyticsEvent) {
        if !self.is_configured() || event.distinct_id.trim().is_empty() {
            return;
        }
        let client = self.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if let Err(err) = client.send_capture(&event).await {
                    tracing::error!("{err}");
                }
            });
        }
    }

    /// Resolves `user_id`'s email from `"User"` and captures the event in the background
    /// (`ProductAnalytics.captureForUser`).
    pub fn capture_for_user(
        &self,
        pool: PgPool,
        user_id: Uuid,
        event: impl Into<String>,
        properties: Map<String, Value>,
    ) {
        if !self.is_configured() {
            return;
        }
        let client = self.clone();
        let event_name = event.into();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let email: Option<String> = sqlx::query_scalar(
                    r#"SELECT "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
                )
                .bind(user_id)
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten()
                .flatten();
                let Some(email) = email.filter(|e| !e.trim().is_empty()) else {
                    return;
                };
                if let Err(err) = client
                    .send_capture(&ProductAnalyticsEvent {
                        event: event_name,
                        distinct_id: email,
                        properties,
                        deduplication_key: None,
                        timestamp: None,
                    })
                    .await
                {
                    tracing::error!("{err}");
                }
            });
        }
    }
}

// ============================================================================
// 2. Outbound Marketing Event Queue Dispatcher (`MarketingEventUtil.ts`)
// ============================================================================

/// Configuration for [`MarketingEventDispatcher`].
#[derive(Clone, Default)]
pub struct MarketingWebhookConfig {
    /// `MARKETING_WEBHOOK_URL`
    pub webhook_url: Option<String>,
    /// `MARKETING_WEBHOOK_SECRET`
    pub webhook_secret: Option<String>,
}

impl fmt::Debug for MarketingWebhookConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MarketingWebhookConfig")
            .field("has_webhook_url", &self.webhook_url.is_some())
            .field("has_webhook_secret", &self.webhook_secret.is_some())
            .finish()
    }
}

impl MarketingWebhookConfig {
    /// Reads `MARKETING_WEBHOOK_URL` and `MARKETING_WEBHOOK_SECRET` from `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            webhook_url: env.get_non_empty("MARKETING_WEBHOOK_URL"),
            webhook_secret: env.get_non_empty("MARKETING_WEBHOOK_SECRET"),
        }
    }

    /// Whether both URL and signing secret are set (`MarketingEventWebhook.isConfigured`).
    pub fn is_configured(&self) -> bool {
        self.webhook_url.is_some() && self.webhook_secret.is_some()
    }

    /// Whether URL is set without a signing secret (`MarketingEventWebhook.isMisconfigured`).
    pub fn is_misconfigured(&self) -> bool {
        self.webhook_url.is_some() && self.webhook_secret.is_none()
    }
}

/// Queues outbound marketing conversion events onto `QueueName::MarketingEvent`
/// (`MarketingEventUtil.emit` / `emitInBackground`).
#[derive(Debug, Clone, Default)]
pub struct MarketingEventDispatcher {
    config: MarketingWebhookConfig,
}

impl MarketingEventDispatcher {
    /// Creates a new dispatcher from `config`.
    pub fn new(config: MarketingWebhookConfig) -> Self {
        Self { config }
    }

    /// Creates a new dispatcher reading `MARKETING_WEBHOOK_*` from `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self::new(MarketingWebhookConfig::from_env(env))
    }

    /// Whether outbound marketing events are enabled.
    pub fn is_configured(&self) -> bool {
        self.config.is_configured()
    }

    /// Enqueues `event` into PostgreSQL `ou_jobs` (`QueueName::MarketingEvent`)
    /// under `event_id` with 5 delivery attempts. Never returns an error to callers.
    pub async fn enqueue(&self, pool: &PgPool, event_id: &str, event: Value) -> bool {
        let event_type = event
            .get("eventType")
            .and_then(Value::as_str)
            .unwrap_or("event");
        if self.config.is_misconfigured() {
            tracing::error!(
                "MarketingEvent: MARKETING_WEBHOOK_URL is set but MARKETING_WEBHOOK_SECRET is not — refusing to send {event_type} unsigned. Set the secret or unset the URL."
            );
            return false;
        }
        if !self.config.is_configured() {
            return false;
        }
        let queue = PgJobQueue::new(pool.clone());
        let mut job = EnqueueJob::new(
            QueueName::MarketingEvent.as_str(),
            json!({ "jobName": "MarketingEvent", "data": event }),
        );
        job.idempotency_key = Some(event_id.to_string());
        job.max_attempts = MARKETING_EVENT_DELIVERY_ATTEMPTS;
        match queue.enqueue(&job).await {
            Ok(_) => {
                tracing::debug!(event_id, event_type, "MarketingEvent: queued");
                true
            }
            Err(err) => {
                tracing::error!(
                    event_id,
                    event_type,
                    error = %err,
                    "MarketingEvent: failed to queue event"
                );
                false
            }
        }
    }

    /// Fire-and-forget enqueue matching `MarketingEventUtil.emitInBackground`.
    pub fn enqueue_in_background(&self, pool: PgPool, event_id: String, event: Value) {
        if !self.config.is_configured() && !self.config.is_misconfigured() {
            return;
        }
        let dispatcher = self.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                dispatcher.enqueue(&pool, &event_id, event).await;
            });
        }
    }
}

// ============================================================================
// 3. Google Analytics Measurement Protocol (`#14695`)
// ============================================================================

/// Configuration for [`GoogleAnalyticsMpClient`].
#[derive(Clone)]
pub struct GoogleAnalyticsMpConfig {
    /// `GoogleTagManagerEnabled` (`BILLING_ENABLED=true && GOOGLE_TAG_MANAGER_ENABLED!=false`).
    pub google_tag_manager_enabled: bool,
    /// `GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET`.
    pub api_secret: Option<String>,
    /// Measurement Protocol endpoint (defaults to [`GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_URL`]).
    pub endpoint_url: String,
    /// Measurement ID (defaults to [`GOOGLE_ANALYTICS_MEASUREMENT_ID`]).
    pub measurement_id: String,
}

impl fmt::Debug for GoogleAnalyticsMpConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleAnalyticsMpConfig")
            .field(
                "google_tag_manager_enabled",
                &self.google_tag_manager_enabled,
            )
            .field("has_api_secret", &self.api_secret.is_some())
            .field("endpoint_url", &self.endpoint_url)
            .field("measurement_id", &self.measurement_id)
            .finish()
    }
}

impl Default for GoogleAnalyticsMpConfig {
    fn default() -> Self {
        Self {
            google_tag_manager_enabled: false,
            api_secret: None,
            endpoint_url: GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_URL.to_string(),
            measurement_id: GOOGLE_ANALYTICS_MEASUREMENT_ID.to_string(),
        }
    }
}

impl GoogleAnalyticsMpConfig {
    /// Reads `BILLING_ENABLED`, `GOOGLE_TAG_MANAGER_ENABLED`, and
    /// `GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET` from `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, &mut warnings);
        let gtm_flag = env.parse_switch("GOOGLE_TAG_MANAGER_ENABLED", true, false, &mut warnings);
        Self {
            google_tag_manager_enabled: billing_enabled && gtm_flag,
            api_secret: env.get_non_empty("GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET"),
            ..Self::default()
        }
    }

    /// Whether Measurement Protocol reporting is active (`GoogleAnalyticsMeasurementProtocol.isConfigured`).
    pub fn is_configured(&self) -> bool {
        self.google_tag_manager_enabled
            && self
                .api_secret
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
    }
}

/// Purchase conversion payload sent to Google Analytics Measurement Protocol
/// (`GoogleAnalyticsPurchase`).
#[derive(Debug, Clone)]
pub struct GoogleAnalyticsPurchase {
    /// Project creator's internal user ID.
    pub user_id: String,
    /// Deduplication transaction ID (marketing event ID, e.g. `first_payment:<projectId>`).
    pub transaction_id: String,
    /// Payment amount in major currency units.
    pub value: f64,
    /// Uppercase currency code (e.g. `"USD"`).
    pub currency: String,
    /// Plan name (e.g. `"Growth"`).
    pub plan: String,
    /// When the payment occurred.
    pub occurred_at: DateTime<Utc>,
    /// Project attribution row used for consent check and `campaign_details`.
    pub attribution: AttributionRow,
}

/// Client for Google Analytics 4 Measurement Protocol (`GoogleAnalyticsMeasurementProtocol.ts`).
#[derive(Clone)]
pub struct GoogleAnalyticsMpClient {
    config: GoogleAnalyticsMpConfig,
    http: Client,
}

impl fmt::Debug for GoogleAnalyticsMpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleAnalyticsMpClient")
            .field("config", &self.config)
            .finish()
    }
}

impl Default for GoogleAnalyticsMpClient {
    fn default() -> Self {
        Self::new(GoogleAnalyticsMpConfig::default())
    }
}

impl GoogleAnalyticsMpClient {
    /// Creates a new Measurement Protocol client from `config`.
    pub fn new(config: GoogleAnalyticsMpConfig) -> Self {
        Self {
            config,
            http: analytics_http_client(),
        }
    }

    /// Creates a new client reading environment configuration via `EnvSource`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self::new(GoogleAnalyticsMpConfig::from_env(env))
    }

    /// Whether GA4 Measurement Protocol is configured and enabled.
    pub fn is_configured(&self) -> bool {
        self.config.is_configured()
    }

    /// Whether `source` carries any campaign (UTM/GAD value, click ID, or first touch),
    /// proving the creator allowed measurement (`GoogleAnalyticsMeasurementProtocol.hasAttribution`).
    pub fn has_attribution(source: &AttributionRow) -> bool {
        let has_campaign_value = UTM_WIRE_TO_PROPERTY
            .iter()
            .any(|&(_, prop)| source.property(prop).is_some())
            || source.property("utmUrl").is_some();
        has_campaign_value
            || !source.click_ids.is_empty()
            || !source.first_touch_attribution.is_empty()
    }

    /// Whether `source` came from a Google Ads click (`isGoogleAdsClick`).
    fn is_google_ads_click(source: &AttributionRow) -> bool {
        GOOGLE_AD_CLICK_ID_KEYS.iter().any(|&key| {
            source.click_ids.get(key).is_some_and(|v| match v {
                Value::String(s) => !s.is_empty(),
                Value::Null => false,
                Value::Bool(b) => *b,
                _ => true,
            })
        }) || source.property("gadSource").is_some()
            || source.property("gadCampaignId").is_some()
    }

    /// Builds GA4 `campaign_details` parameters (`GoogleAnalyticsMeasurementProtocol.getCampaignDetails`).
    pub fn campaign_details(source: &AttributionRow) -> Option<Map<String, Value>> {
        let mut details = Map::new();
        for &(prop_key, param) in GA_CAMPAIGN_DETAILS_PARAMS {
            if let Some(val) = source.property(prop_key) {
                let capped: String = val.chars().take(MAX_GA_PARAMETER_VALUE_LENGTH).collect();
                details.insert(param.to_string(), Value::String(capped));
            }
        }
        if details.is_empty() {
            if !Self::is_google_ads_click(source) {
                return None;
            }
            details.insert("source".to_string(), Value::String("google".to_string()));
            details.insert("medium".to_string(), Value::String("cpc".to_string()));
        }
        if !details.contains_key("campaign_id") {
            if let Some(gad_campaign_id) = source.property("gadCampaignId") {
                let capped: String = gad_campaign_id
                    .chars()
                    .take(MAX_GA_PARAMETER_VALUE_LENGTH)
                    .collect();
                details.insert("campaign_id".to_string(), Value::String(capped));
            }
        }
        Some(details)
    }

    /// Stable GA4 client ID derived from `user_id` (`GoogleAnalyticsMeasurementProtocol.getClientId`).
    pub fn client_id(user_id: &str) -> String {
        let digest =
            Sha256::digest(format!("oneuptime-google-analytics-client:{user_id}").as_bytes());
        let first = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
        let second = u32::from_be_bytes([digest[4], digest[5], digest[6], digest[7]]);
        format!("{first}.{second}")
    }

    /// Builds the GA4 Measurement Protocol JSON body (`GoogleAnalyticsMeasurementProtocol.buildRequestBody`).
    pub fn build_purchase_body(purchase: &GoogleAnalyticsPurchase, now: DateTime<Utc>) -> Value {
        let campaign_details = Self::campaign_details(&purchase.attribution);
        let timestamp_micros = purchase
            .occurred_at
            .timestamp_millis()
            .min(now.timestamp_millis())
            .saturating_mul(1000);
        let mut events = Vec::new();
        if let Some(details) = campaign_details {
            events.push(json!({
                "name": "campaign_details",
                "params": details,
            }));
        }
        events.push(json!({
            "name": "purchase",
            "params": {
                "transaction_id": purchase.transaction_id,
                "value": purchase.value,
                "currency": purchase.currency,
                "items": [{
                    "item_id": purchase.plan,
                    "item_name": purchase.plan,
                    "price": purchase.value,
                    "quantity": 1,
                }],
            },
        }));
        json!({
            "client_id": Self::client_id(&purchase.user_id),
            "user_id": purchase.user_id,
            "timestamp_micros": timestamp_micros,
            "consent": {
                "ad_user_data": "GRANTED",
                "ad_personalization": "GRANTED",
            },
            "events": events,
        })
    }

    /// Sends one purchase conversion synchronously (`GoogleAnalyticsMeasurementProtocol.sendPurchase`).
    /// Never includes `api_secret` in any log or error string.
    pub async fn send_purchase(&self, purchase: &GoogleAnalyticsPurchase) -> Result<bool, String> {
        if !self.is_configured() || purchase.user_id.trim().is_empty() {
            return Ok(false);
        }
        if !Self::has_attribution(&purchase.attribution) {
            tracing::debug!(
                transaction_id = %purchase.transaction_id,
                "GoogleAnalytics: not sending purchase: the project carries no campaign, so nothing says its creator allowed measurement."
            );
            return Ok(false);
        }
        let Some(api_secret) = self.config.api_secret.as_deref() else {
            return Ok(false);
        };
        let body = Self::build_purchase_body(purchase, Utc::now());
        let resp = self
            .http
            .post(&self.config.endpoint_url)
            .query(&[
                ("measurement_id", self.config.measurement_id.as_str()),
                ("api_secret", api_secret),
            ])
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|err| {
                // Scrub query string / URL details so api_secret can never leak into logs.
                format!(
                    "GoogleAnalytics: failed to send purchase {}: {}",
                    purchase.transaction_id,
                    err.without_url()
                )
            })?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!(
                "GoogleAnalytics: failed to send purchase {}: HTTP {}",
                purchase.transaction_id,
                status.as_u16()
            ));
        }
        tracing::debug!(
            transaction_id = %purchase.transaction_id,
            "GoogleAnalytics: sent purchase through the Measurement Protocol."
        );
        Ok(true)
    }

    /// Fire-and-forget purchase submission (`GoogleAnalyticsMeasurementProtocol.sendPurchaseInBackground`).
    pub fn send_purchase_in_background(&self, purchase: GoogleAnalyticsPurchase) {
        if !self.is_configured() || purchase.user_id.trim().is_empty() {
            return;
        }
        let client = self.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if let Err(err) = client.send_purchase(&purchase).await {
                    tracing::error!("{err}");
                }
            });
        }
    }
}

// ============================================================================
// 4. Unified SaaS Analytics Facade & Event Emitters (`#14695`, `#15568`)
// ============================================================================

/// Inputs for `server/subscription_started` + `MarketingEventType::SubscriptionStarted`.
#[derive(Debug)]
pub struct SubscriptionStartedInput<'a> {
    /// Project ID.
    pub project_id: &'a str,
    /// Project creator's email (`Project.createdOwnerEmail`).
    pub owner_email: &'a str,
    /// Selected subscription plan.
    pub plan: &'a SubscriptionPlan,
    /// Selected payment provider plan price ID (monthly or yearly).
    pub plan_id: &'a str,
    /// Initial seat count.
    pub seats: u64,
    /// Trial end timestamp, if the plan opened on a free trial.
    pub trial_ends_at: Option<DateTime<Utc>>,
    /// Project creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Project attribution columns.
    pub attribution: &'a AttributionRow,
}

/// Facade bundling server-side PostHog capture, `MarketingEvent` queue dispatch,
/// and Google Analytics Measurement Protocol reporting.
#[derive(Debug, Clone, Default)]
pub struct SaasAnalytics {
    /// PostHog server-side capture client.
    pub product_analytics: ProductAnalyticsClient,
    /// Outbound `MarketingEvent` queue dispatcher.
    pub marketing: MarketingEventDispatcher,
    /// Google Analytics 4 Measurement Protocol client.
    pub google_analytics: GoogleAnalyticsMpClient,
    /// Whether `BILLING_ENABLED=true`.
    pub billing_enabled: bool,
    /// Whether this server runs the Enterprise Edition.
    pub is_enterprise_edition: bool,
}

impl SaasAnalytics {
    /// Reads all analytics and marketing settings from `env`.
    pub fn from_env(env: &EnvSource, is_enterprise_edition: bool) -> Self {
        let mut warnings = Vec::new();
        let billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, &mut warnings);
        Self {
            product_analytics: ProductAnalyticsClient::from_env(env),
            marketing: MarketingEventDispatcher::from_env(env),
            google_analytics: GoogleAnalyticsMpClient::from_env(env),
            billing_enabled,
            is_enterprise_edition,
        }
    }

    /// Edition label carried on activation and test-page events (`ProjectMilestoneService.getEdition`).
    pub fn edition(&self) -> &'static str {
        if self.billing_enabled {
            "cloud"
        } else if self.is_enterprise_edition {
            "enterprise"
        } else {
            "community"
        }
    }

    /// Emits `server/user_created` + `MarketingEventType::SignUp` (`UserService.onCreateSuccess`).
    pub fn on_user_created(
        &self,
        pool: Option<&PgPool>,
        user_id: &str,
        email: &str,
        has_password: bool,
        created_at: DateTime<Utc>,
        attribution: &AttributionRow,
    ) {
        let email = email.trim();
        if email.is_empty() {
            return;
        }
        let mut props = attribution.utm_analytics_properties();
        props.insert("has_password".to_string(), Value::Bool(has_password));
        props.insert(
            "utm_url".to_string(),
            Value::String(attribution.utm_url.clone().unwrap_or_default()),
        );
        props.insert(
            "click_ids".to_string(),
            Value::Object(attribution.click_ids.clone()),
        );
        props.insert(
            "first_touch".to_string(),
            Value::Object(attribution.first_touch_attribution.clone()),
        );
        self.product_analytics.capture(ProductAnalyticsEvent {
            event: "server/user_created".to_string(),
            distinct_id: email.to_string(),
            properties: props,
            deduplication_key: None,
            timestamp: None,
        });

        if let Some(pool) = pool {
            let event_id = format!("{}:{user_id}", MarketingEventType::SignUp.as_str());
            let mut data = Map::new();
            data.insert("userId".to_string(), Value::String(user_id.to_string()));
            data.insert("hasPassword".to_string(), Value::Bool(has_password));
            let event = build_marketing_event(
                MarketingEventType::SignUp,
                &event_id,
                created_at,
                Some(email),
                Some(attribution),
                data,
            );
            self.marketing
                .enqueue_in_background(pool.clone(), event_id, event);
        }
    }

    /// Emits `server/project_created` (`ProjectService.onCreateSuccess`).
    pub fn on_project_created(
        &self,
        project_id: &str,
        owner_email: &str,
        plan_name: &str,
        attribution: &AttributionRow,
    ) {
        let owner_email = owner_email.trim();
        if owner_email.is_empty() {
            return;
        }
        let mut props = attribution.utm_analytics_properties();
        props.insert(
            "project_id".to_string(),
            Value::String(project_id.to_string()),
        );
        props.insert("plan".to_string(), Value::String(plan_name.to_string()));
        props.insert(
            "click_ids".to_string(),
            Value::Object(attribution.click_ids.clone()),
        );
        self.product_analytics.capture(ProductAnalyticsEvent {
            event: "server/project_created".to_string(),
            distinct_id: owner_email.to_string(),
            properties: props,
            deduplication_key: None,
            timestamp: None,
        });
    }

    /// Emits `server/subscription_started` + `MarketingEventType::SubscriptionStarted`
    /// for paid plans (`ProjectService.captureSubscriptionStartedAnalytics`).
    pub fn on_subscription_started(
        &self,
        pool: Option<&PgPool>,
        input: SubscriptionStartedInput<'_>,
    ) {
        let owner_email = input.owner_email.trim();
        if owner_email.is_empty() {
            return;
        }
        let monthly_amount_usd = plan_monthly_amount_usd(Some(input.plan), Some(input.plan_id));
        let plan_is_paid =
            input.plan.is_custom_pricing() || monthly_amount_usd.is_some_and(|amount| amount > 0);
        if !plan_is_paid {
            return;
        }
        let mut props = input.attribution.utm_analytics_properties();
        props.insert(
            "project_id".to_string(),
            Value::String(input.project_id.to_string()),
        );
        props.insert(
            "new_plan".to_string(),
            Value::String(input.plan.name().to_string()),
        );
        props.insert("seats".to_string(), json!(input.seats));
        props.insert("is_paid_conversion".to_string(), Value::Bool(true));
        props.insert(
            "has_custom_pricing".to_string(),
            Value::Bool(input.plan.is_custom_pricing()),
        );
        props.insert(
            "is_trial".to_string(),
            Value::Bool(input.trial_ends_at.is_some()),
        );
        if let Some(trial_end) = input.trial_ends_at {
            props.insert(
                "trial_ends_at".to_string(),
                Value::String(trial_end.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
        props.insert(
            "click_ids".to_string(),
            Value::Object(input.attribution.click_ids.clone()),
        );
        if let Some(monthly) = monthly_amount_usd {
            props.insert("new_monthly_amount_in_usd".to_string(), json!(monthly));
            props.insert(
                "value".to_string(),
                json!(monthly.saturating_mul(i64::try_from(input.seats).unwrap_or(1))),
            );
            props.insert("currency".to_string(), Value::String("USD".to_string()));
        }

        self.product_analytics.capture(ProductAnalyticsEvent {
            event: "server/subscription_started".to_string(),
            distinct_id: owner_email.to_string(),
            properties: props.clone(),
            deduplication_key: None,
            timestamp: None,
        });

        if let Some(pool) = pool {
            let event_id = format!(
                "{}:{}",
                MarketingEventType::SubscriptionStarted.as_str(),
                input.project_id
            );
            let event = build_marketing_event(
                MarketingEventType::SubscriptionStarted,
                &event_id,
                input.created_at,
                Some(owner_email),
                Some(input.attribution),
                props,
            );
            self.marketing
                .enqueue_in_background(pool.clone(), event_id, event);
        }
    }

    /// Emits `server/subscription_plan_changed` and (for tier moves)
    /// `MarketingEventType::SubscriptionUpgraded` / `SubscriptionDowngraded`
    /// (`ProjectService.capturePlanChangeAnalytics`).
    pub async fn on_plan_changed(
        &self,
        pool: &PgPool,
        plans: &SubscriptionPlans,
        project_id: Uuid,
        from_plan_id: Option<&str>,
        to_plan_id: &str,
        seats: u64,
    ) {
        if !self.product_analytics.is_configured()
            && !self.marketing.is_configured()
            && !self.marketing.config.is_misconfigured()
        {
            return;
        }
        if from_plan_id == Some(to_plan_id) {
            return;
        }
        let Some(new_plan) = plans.by_id(to_plan_id) else {
            return;
        };
        let Ok(Some(row)) = sqlx::query(
            r#"SELECT "createdOwnerEmail",
                      "utmSource", "utmMedium", "utmCampaign", "utmTerm", "utmContent", "utmUrl",
                      "utmId", "utmSourcePlatform", "utmCreativeFormat", "utmMarketingTactic",
                      "gadSource", "gadCampaignId", "clickIds", "firstTouchAttribution"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await
        else {
            return;
        };
        let owner_email: Option<String> = row
            .try_get::<Option<String>, _>("createdOwnerEmail")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());
        let Some(owner_email) = owner_email else {
            return;
        };
        let attribution = AttributionRow::from_sql_row(&row);
        let old_plan = from_plan_id.and_then(|id| plans.by_id(id));
        let old_monthly = plan_monthly_amount_usd(old_plan, from_plan_id);
        let new_monthly = plan_monthly_amount_usd(Some(new_plan), Some(to_plan_id));
        let old_order = old_plan.and_then(SubscriptionPlan::plan_order);
        let new_order = new_plan.plan_order();
        let is_upgrade = matches!((old_order, new_order), (Some(o), Some(n)) if n > o);
        let is_downgrade = matches!((old_order, new_order), (Some(o), Some(n)) if n < o);
        let is_interval_change = matches!((old_order, new_order), (Some(o), Some(n)) if n == o);
        let new_plan_is_paid =
            new_plan.is_custom_pricing() || new_monthly.is_some_and(|amount| amount > 0);
        let is_paid_conversion = old_monthly == Some(0) && new_plan_is_paid;

        let mut props = attribution.utm_analytics_properties();
        props.insert(
            "project_id".to_string(),
            Value::String(project_id.to_string()),
        );
        props.insert(
            "old_plan".to_string(),
            Value::String(
                old_plan
                    .map(SubscriptionPlan::name)
                    .unwrap_or_default()
                    .to_string(),
            ),
        );
        props.insert(
            "new_plan".to_string(),
            Value::String(new_plan.name().to_string()),
        );
        props.insert("seats".to_string(), json!(seats));
        props.insert("is_upgrade".to_string(), Value::Bool(is_upgrade));
        props.insert("is_downgrade".to_string(), Value::Bool(is_downgrade));
        props.insert(
            "is_interval_change".to_string(),
            Value::Bool(is_interval_change),
        );
        props.insert(
            "is_paid_conversion".to_string(),
            Value::Bool(is_paid_conversion),
        );
        props.insert(
            "has_custom_pricing".to_string(),
            Value::Bool(new_plan.is_custom_pricing()),
        );
        props.insert(
            "click_ids".to_string(),
            Value::Object(attribution.click_ids.clone()),
        );
        if let Some(old_amount) = old_monthly {
            props.insert("old_monthly_amount_in_usd".to_string(), json!(old_amount));
        }
        if let Some(new_amount) = new_monthly {
            props.insert("new_monthly_amount_in_usd".to_string(), json!(new_amount));
            props.insert(
                "value".to_string(),
                json!(new_amount.saturating_mul(i64::try_from(seats).unwrap_or(1))),
            );
            props.insert("currency".to_string(), Value::String("USD".to_string()));
        }

        self.product_analytics.capture(ProductAnalyticsEvent {
            event: "server/subscription_plan_changed".to_string(),
            distinct_id: owner_email.clone(),
            properties: props.clone(),
            deduplication_key: None,
            timestamp: None,
        });

        if is_upgrade || is_downgrade {
            let event_type = if is_upgrade {
                MarketingEventType::SubscriptionUpgraded
            } else {
                MarketingEventType::SubscriptionDowngraded
            };
            let occurred_at = Utc::now();
            let event_id = format!(
                "{}:{}:{}",
                event_type.as_str(),
                project_id,
                occurred_at.to_rfc3339_opts(SecondsFormat::Millis, true)
            );
            let event = build_marketing_event(
                event_type,
                &event_id,
                occurred_at,
                Some(&owner_email),
                Some(&attribution),
                props,
            );
            self.marketing.enqueue(pool, &event_id, event).await;
        }
    }

    /// Records a project activation milestone idempotently (`ProjectMilestoneService.reach`)
    /// and emits `activation/<milestone>` to PostHog when inserted for the first time.
    pub async fn reach_milestone(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        milestone: &str,
        reached_at: DateTime<Utc>,
    ) -> bool {
        let inserted: Option<Uuid> = sqlx::query_scalar(
            r#"INSERT INTO "ProjectMilestone"
                 ("_id", "version", "projectId", "milestone", "reachedAt", "wasBackfilled", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, false, now(), now())
               ON CONFLICT ("projectId", "milestone") DO NOTHING
               RETURNING "_id""#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(milestone)
        .bind(reached_at)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        if inserted.is_none() {
            return false;
        }
        self.capture_milestone_event(pool, project_id, milestone, reached_at)
            .await;
        true
    }

    /// Emits `activation/<milestone>` to PostHog (`ProjectMilestoneService.sendMilestoneEvent`).
    pub async fn capture_milestone_event(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        milestone: &str,
        reached_at: DateTime<Utc>,
    ) {
        if !self.product_analytics.is_configured() {
            return;
        }
        let Ok(Some(row)) = sqlx::query(
            r#"SELECT "createdAt", "planName", "createdOwnerEmail"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await
        else {
            return;
        };
        let owner_email: Option<String> = row
            .try_get::<Option<String>, _>("createdOwnerEmail")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());
        let Some(owner_email) = owner_email else {
            return;
        };
        let created_at: Option<DateTime<Utc>> = row
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
            .ok()
            .flatten();
        let plan_name: String = row
            .try_get::<Option<String>, _>("planName")
            .ok()
            .flatten()
            .unwrap_or_default();

        let mut props = Map::new();
        props.insert(
            "project_id".to_string(),
            Value::String(project_id.to_string()),
        );
        props.insert("plan".to_string(), Value::String(plan_name));
        props.insert(
            "edition".to_string(),
            Value::String(self.edition().to_string()),
        );
        props.insert(
            "milestone".to_string(),
            Value::String(milestone.to_string()),
        );
        if let Some(project_created_at) = created_at {
            let diff_ms =
                (reached_at.timestamp_millis() - project_created_at.timestamp_millis()).max(0);
            let secs = (diff_ms + 500) / 1000;
            props.insert("seconds_since_project_created".to_string(), json!(secs));
        }

        self.product_analytics.capture(ProductAnalyticsEvent {
            event: format!("activation/{milestone}"),
            distinct_id: owner_email,
            properties: props,
            deduplication_key: Some(format!("activation:{project_id}:{milestone}")),
            timestamp: Some(reached_at),
        });
    }

    /// Emits `test_page/sent` (`OnCallTestPageEvents.onTestPageSent`).
    pub fn on_test_page_sent(
        &self,
        pool: PgPool,
        project_id: Uuid,
        execution_log_id: String,
        sent_by_user_id: Uuid,
        kind: String,
        record_kind: String,
    ) {
        if !self.product_analytics.is_configured() {
            return;
        }
        let analytics = self.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let plan_name: String = sqlx::query_scalar(
                    r#"SELECT "planName" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
                )
                .bind(project_id)
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten()
                .flatten()
                .unwrap_or_default();
                let mut props = Map::new();
                props.insert(
                    "project_id".to_string(),
                    Value::String(project_id.to_string()),
                );
                props.insert("plan".to_string(), Value::String(plan_name));
                props.insert(
                    "edition".to_string(),
                    Value::String(analytics.edition().to_string()),
                );
                props.insert(
                    "execution_log_id".to_string(),
                    Value::String(execution_log_id),
                );
                props.insert("kind".to_string(), Value::String(kind));
                props.insert("record_kind".to_string(), Value::String(record_kind));
                analytics
                    .product_analytics
                    .capture_for_user(pool, sent_by_user_id, "test_page/sent", props);
            });
        }
    }

    /// Records `first_test_page_acknowledged` milestone, notes the user on the project's
    /// welcome checklist, and emits `test_page/acknowledged`
    /// (`OnCallTestPageEvents.onTestPageAcknowledged`).
    pub fn on_test_page_acknowledged(
        &self,
        pool: PgPool,
        project_id: Uuid,
        execution_log_id: String,
        acknowledged_by_user_id: Uuid,
        channel: String,
    ) {
        let analytics = self.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                analytics
                    .reach_milestone(&pool, project_id, "first_test_page_acknowledged", Utc::now())
                    .await;
                note_test_page_acknowledged_in_welcome_checklist(
                    &pool,
                    project_id,
                    acknowledged_by_user_id,
                )
                .await;
                if !analytics.product_analytics.is_configured() {
                    return;
                }
                let plan_name: String = sqlx::query_scalar(
                    r#"SELECT "planName" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
                )
                .bind(project_id)
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten()
                .flatten()
                .unwrap_or_default();
                let mut props = Map::new();
                props.insert(
                    "project_id".to_string(),
                    Value::String(project_id.to_string()),
                );
                props.insert("plan".to_string(), Value::String(plan_name));
                props.insert(
                    "edition".to_string(),
                    Value::String(analytics.edition().to_string()),
                );
                props.insert(
                    "execution_log_id".to_string(),
                    Value::String(execution_log_id),
                );
                props.insert("channel".to_string(), Value::String(channel));
                analytics.product_analytics.capture_for_user(
                    pool,
                    acknowledged_by_user_id,
                    "test_page/acknowledged",
                    props,
                );
            });
        }
    }

    /// Reports a paid Stripe invoice (`BillingMarketingEvents.reportFirstPayment`).
    ///
    /// Emits `server/first_payment` to PostHog, enqueues `MarketingEventType::FirstPayment`
    /// onto `QueueName::MarketingEvent`, and — when this is a trial conversion and the
    /// project carries attribution — sends a GA4 Measurement Protocol `purchase` event.
    pub async fn report_billing_first_payment(
        &self,
        pool: &PgPool,
        plans: &SubscriptionPlans,
        report: &BillingInvoicePaidReport,
    ) -> bool {
        if report.invoice_id.trim().is_empty()
            || report.customer_id.trim().is_empty()
            || report.amount_paid_minor <= 0
        {
            return false;
        }
        let Ok(Some(row)) = sqlx::query(
            r#"SELECT "_id", "createdOwnerEmail", "createdByUserId", "paymentProviderPlanId",
                      "trialEndsAt", "billingMarketplace",
                      "utmSource", "utmMedium", "utmCampaign", "utmTerm", "utmContent", "utmUrl",
                      "utmId", "utmSourcePlatform", "utmCreativeFormat", "utmMarketingTactic",
                      "gadSource", "gadCampaignId", "clickIds", "firstTouchAttribution"
               FROM "Project"
               WHERE "paymentProviderCustomerId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(&report.customer_id)
        .fetch_optional(pool)
        .await
        else {
            return false;
        };
        let Ok(project_id) = row.try_get::<Uuid, _>("_id") else {
            return false;
        };
        let Some(owner_email) = row
            .try_get::<Option<String>, _>("createdOwnerEmail")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
        else {
            return false;
        };
        let plan_id = row
            .try_get::<Option<String>, _>("paymentProviderPlanId")
            .ok()
            .flatten();
        let Some(plan) = paid_plan_for_id(plans, plan_id.as_deref()) else {
            return false;
        };
        if !is_first_paid_invoice(
            &report.invoice_id,
            report.paid_at.timestamp(),
            &report.customer_paid_invoices,
        ) {
            return false;
        }

        let amount_paid = amount_in_major_units(report.amount_paid_minor, &report.currency);
        let currency = report.currency.to_ascii_uppercase();
        let trial_ends_at: Option<DateTime<Utc>> = row
            .try_get::<Option<DateTime<Utc>>, _>("trialEndsAt")
            .ok()
            .flatten();
        let is_trial_conversion = report.billing_reason.as_deref() == Some("subscription_cycle")
            && trial_ends_at.is_some_and(|ends_at| {
                (report.invoice_created - ends_at.timestamp()).abs()
                    <= TRIAL_END_INVOICE_WINDOW_SECS
            });

        let attribution = AttributionRow::from_sql_row(&row);
        let event_id = format!("{}:{project_id}", MarketingEventType::FirstPayment.as_str());

        let mut props = attribution.utm_analytics_properties();
        props.insert(
            "project_id".to_string(),
            Value::String(project_id.to_string()),
        );
        props.insert(
            "invoice_id".to_string(),
            Value::String(report.invoice_id.clone()),
        );
        props.insert("plan".to_string(), Value::String(plan.name().to_string()));
        props.insert("amount_paid".to_string(), json!(amount_paid));
        props.insert("currency".to_string(), Value::String(currency.clone()));
        props.insert("value".to_string(), json!(amount_paid));
        props.insert(
            "is_trial_conversion".to_string(),
            Value::Bool(is_trial_conversion),
        );
        props.insert(
            "has_custom_pricing".to_string(),
            Value::Bool(plan.is_custom_pricing()),
        );
        if let Some(ends_at) = trial_ends_at {
            props.insert(
                "trial_ends_at".to_string(),
                Value::String(ends_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
        props.insert(
            "click_ids".to_string(),
            Value::Object(attribution.click_ids.clone()),
        );

        self.product_analytics.capture(ProductAnalyticsEvent {
            event: format!("server/{}", MarketingEventType::FirstPayment.as_str()),
            distinct_id: owner_email.clone(),
            properties: props.clone(),
            deduplication_key: Some(event_id.clone()),
            timestamp: Some(report.paid_at),
        });

        let event = build_marketing_event(
            MarketingEventType::FirstPayment,
            &event_id,
            report.paid_at,
            Some(&owner_email),
            Some(&attribution),
            props,
        );
        self.marketing.enqueue(pool, &event_id, event).await;

        let created_by_user_id: Option<Uuid> = row
            .try_get::<Option<Uuid>, _>("createdByUserId")
            .ok()
            .flatten();
        if is_trial_conversion {
            if let Some(uid) = created_by_user_id {
                self.google_analytics
                    .send_purchase_in_background(GoogleAnalyticsPurchase {
                        user_id: uid.to_string(),
                        transaction_id: event_id,
                        value: amount_paid,
                        currency,
                        plan: plan.name().to_string(),
                        occurred_at: report.paid_at,
                        attribution,
                    });
            }
        }
        true
    }

    /// Reports a Stripe subscription ending (`BillingMarketingEvents.reportSubscriptionEnded`).
    ///
    /// Emits `server/subscription_ended` to PostHog and enqueues
    /// `MarketingEventType::SubscriptionEnded` onto `QueueName::MarketingEvent`.
    pub async fn report_billing_subscription_ended(
        &self,
        pool: &PgPool,
        plans: &SubscriptionPlans,
        report: &BillingSubscriptionEndedReport,
    ) -> bool {
        if report.subscription_id.trim().is_empty()
            || report.customer_id.trim().is_empty()
            || !matches!(
                report.status.as_str(),
                "canceled" | "unpaid" | "incomplete_expired"
            )
            || report.was_replaced
        {
            return false;
        }
        let Some(plan) = report
            .plan_price_ids
            .iter()
            .find_map(|price_id| paid_plan_for_id(plans, Some(price_id.as_str())))
        else {
            return false;
        };

        let Some(owner) = find_subscription_owner(pool, &report.subscription_id).await else {
            return false;
        };

        let (lifetime_minor, paid_currency) = sum_paid_invoices(&report.customer_paid_invoices);
        let currency = paid_currency
            .or_else(|| {
                report
                    .currency
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.to_ascii_lowercase())
            })
            .unwrap_or_else(|| "usd".to_string());
        let ever_paid = lifetime_minor > 0;
        let reason = subscription_end_reason(
            &report.status,
            report.cancellation_reason.as_deref(),
            report.ended_at,
            ever_paid,
            report.trial_ends_at,
            owner.is_project_deleted,
        );

        let attribution = owner.attribution.unwrap_or_default();
        let mut props = attribution.utm_analytics_properties();
        props.insert("project_id".to_string(), Value::String(owner.project_id));
        props.insert(
            "subscription_id".to_string(),
            Value::String(report.subscription_id.clone()),
        );
        props.insert("plan".to_string(), Value::String(plan.name().to_string()));
        props.insert("status".to_string(), Value::String(report.status.clone()));
        props.insert("reason".to_string(), Value::String(reason.to_string()));
        props.insert("ever_paid".to_string(), Value::Bool(ever_paid));
        props.insert(
            "lifetime_amount_paid".to_string(),
            json!(amount_in_major_units(lifetime_minor, &currency)),
        );
        props.insert(
            "currency".to_string(),
            Value::String(currency.to_ascii_uppercase()),
        );
        props.insert(
            "has_custom_pricing".to_string(),
            Value::Bool(plan.is_custom_pricing()),
        );
        if let Some(ends_at) = report.trial_ends_at {
            props.insert(
                "trial_ends_at".to_string(),
                Value::String(ends_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
        props.insert(
            "click_ids".to_string(),
            Value::Object(attribution.click_ids.clone()),
        );

        let event_id = format!(
            "{}:{}",
            MarketingEventType::SubscriptionEnded.as_str(),
            report.subscription_id
        );
        self.product_analytics.capture(ProductAnalyticsEvent {
            event: format!("server/{}", MarketingEventType::SubscriptionEnded.as_str()),
            distinct_id: owner.email.clone(),
            properties: props.clone(),
            deduplication_key: Some(event_id.clone()),
            timestamp: Some(report.ended_at),
        });

        let event = build_marketing_event(
            MarketingEventType::SubscriptionEnded,
            &event_id,
            report.ended_at,
            Some(&owner.email),
            owner.has_project_attribution.then_some(&attribution),
            props,
        );
        self.marketing.enqueue(pool, &event_id, event).await;
        true
    }
}

/// How close to a trial's end Stripe's converting invoice is raised (`TRIAL_END_INVOICE_WINDOW_IN_SECONDS`).
pub const TRIAL_END_INVOICE_WINDOW_SECS: i64 = 2 * 24 * 60 * 60;

const ZERO_DECIMAL_CURRENCIES: &[&str] = &[
    "bif", "clp", "djf", "gnf", "jpy", "kmf", "krw", "mga", "pyg", "rwf", "ugx", "vnd", "vuv",
    "xaf", "xof", "xpf",
];

const THREE_DECIMAL_CURRENCIES: &[&str] = &["bhd", "jod", "kwd", "omr", "tnd"];

/// Summary of one paid Stripe invoice returned when checking first-payment or lifetime revenue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaidInvoiceInfo {
    /// Stripe invoice ID (`in_...`).
    pub id: String,
    /// Minor-unit `amount_paid`.
    pub amount_paid: i64,
    /// Lowercase ISO currency code.
    pub currency: String,
    /// Unix timestamp when paid (`status_transitions.paid_at || created`).
    pub paid_at: i64,
}

/// Inputs for [`SaasAnalytics::report_billing_first_payment`].
#[derive(Debug, Clone)]
pub struct BillingInvoicePaidReport {
    /// Stripe invoice ID.
    pub invoice_id: String,
    /// Stripe customer ID.
    pub customer_id: String,
    /// Minor-unit `amount_paid`.
    pub amount_paid_minor: i64,
    /// Currency code (`"usd"`).
    pub currency: String,
    /// Stripe `billing_reason` (e.g. `"subscription_cycle"`).
    pub billing_reason: Option<String>,
    /// Unix timestamp of `invoice.created`.
    pub invoice_created: i64,
    /// Timestamp when the invoice was paid (`status_transitions.paid_at || event.created`).
    pub paid_at: DateTime<Utc>,
    /// Paid invoices of this Stripe customer (used to confirm this is the first payment).
    pub customer_paid_invoices: Vec<PaidInvoiceInfo>,
}

/// Inputs for [`SaasAnalytics::report_billing_subscription_ended`].
#[derive(Debug, Clone)]
pub struct BillingSubscriptionEndedReport {
    /// Stripe subscription ID.
    pub subscription_id: String,
    /// Stripe customer ID.
    pub customer_id: String,
    /// Terminal Stripe status (`canceled`, `unpaid`, `incomplete_expired`).
    pub status: String,
    /// Optional `cancellation_details.reason`.
    pub cancellation_reason: Option<String>,
    /// Price IDs carried on `subscription.items.data[].price.id`.
    pub plan_price_ids: Vec<String>,
    /// Subscription currency, if set.
    pub currency: Option<String>,
    /// Trial end timestamp on the subscription, if any.
    pub trial_ends_at: Option<DateTime<Utc>>,
    /// Timestamp the subscription ended.
    pub ended_at: DateTime<Utc>,
    /// Whether another subscription for the customer replaced this one (`metadata.replacedSubscriptionId`).
    pub was_replaced: bool,
    /// Paid invoices of this customer for lifetime paid calculation.
    pub customer_paid_invoices: Vec<PaidInvoiceInfo>,
}

struct SubscriptionOwner {
    project_id: String,
    email: String,
    attribution: Option<AttributionRow>,
    has_project_attribution: bool,
    is_project_deleted: bool,
}

async fn find_subscription_owner(
    pool: &PgPool,
    subscription_id: &str,
) -> Option<SubscriptionOwner> {
    if let Ok(Some(row)) = sqlx::query(
        r#"SELECT "_id", "createdOwnerEmail", "billingMarketplace",
                  "utmSource", "utmMedium", "utmCampaign", "utmTerm", "utmContent", "utmUrl",
                  "utmId", "utmSourcePlatform", "utmCreativeFormat", "utmMarketingTactic",
                  "gadSource", "gadCampaignId", "clickIds", "firstTouchAttribution"
           FROM "Project"
           WHERE "paymentProviderSubscriptionId" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(subscription_id)
    .fetch_optional(pool)
    .await
    {
        let project_id = row.try_get::<Uuid, _>("_id").ok()?;
        let email = row
            .try_get::<Option<String>, _>("createdOwnerEmail")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())?;
        let has_marketplace_col = row
            .try_get::<Option<String>, _>("billingMarketplace")
            .ok()
            .flatten()
            .is_some_and(|s| !s.trim().is_empty());
        if has_marketplace_col {
            return None;
        }
        let has_marketplace_sub: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "MarketplaceSubscription"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .fetch_one(pool)
        .await
        .unwrap_or(false);
        if has_marketplace_sub {
            return None;
        }
        return Some(SubscriptionOwner {
            project_id: project_id.to_string(),
            email,
            attribution: Some(AttributionRow::from_sql_row(&row)),
            has_project_attribution: true,
            is_project_deleted: false,
        });
    }

    let row = sqlx::query(
        r#"SELECT "projectId", "projectCreatedByUserEmail"
           FROM "DeletedProject"
           WHERE "paymentProviderSubscriptionId" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(subscription_id)
    .fetch_optional(pool)
    .await
    .ok()??;
    let project_id = row.try_get::<Option<Uuid>, _>("projectId").ok().flatten()?;
    let email = row
        .try_get::<Option<String>, _>("projectCreatedByUserEmail")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())?;
    Some(SubscriptionOwner {
        project_id: project_id.to_string(),
        email,
        attribution: None,
        has_project_attribution: false,
        is_project_deleted: true,
    })
}

fn amount_in_major_units(amount_minor: i64, currency: &str) -> f64 {
    let lower = currency.trim().to_ascii_lowercase();
    if ZERO_DECIMAL_CURRENCIES.contains(&lower.as_str()) {
        amount_minor as f64
    } else if THREE_DECIMAL_CURRENCIES.contains(&lower.as_str()) {
        amount_minor as f64 / 1000.0
    } else {
        amount_minor as f64 / 100.0
    }
}

fn paid_plan_for_id<'a>(
    plans: &'a SubscriptionPlans,
    price_id: Option<&str>,
) -> Option<&'a SubscriptionPlan> {
    let price_id = price_id?.trim();
    if price_id.is_empty() {
        return None;
    }
    let plan = plans.by_id(price_id)?;
    if plan.is_custom_pricing() {
        return Some(plan);
    }
    let monthly = plan_monthly_amount_usd(Some(plan), Some(price_id))?;
    (monthly > 0).then_some(plan)
}

fn is_first_paid_invoice(
    invoice_id: &str,
    paid_at: i64,
    paid_invoices: &[PaidInvoiceInfo],
) -> bool {
    for other in paid_invoices {
        if other.id == invoice_id || other.amount_paid <= 0 {
            continue;
        }
        if other.paid_at < paid_at || (other.paid_at == paid_at && other.id.as_str() < invoice_id) {
            return false;
        }
    }
    true
}

fn sum_paid_invoices(paid_invoices: &[PaidInvoiceInfo]) -> (i64, Option<String>) {
    let mut total: i64 = 0;
    let mut currency: Option<String> = None;
    for inv in paid_invoices {
        if inv.amount_paid <= 0 {
            continue;
        }
        let inv_currency = inv.currency.to_ascii_lowercase();
        let chosen = currency.get_or_insert_with(|| inv_currency.clone());
        if *chosen == inv_currency {
            total = total.saturating_add(inv.amount_paid);
        }
    }
    (total, currency)
}

fn subscription_end_reason(
    status: &str,
    cancellation_reason: Option<&str>,
    ended_at: DateTime<Utc>,
    ever_paid: bool,
    trial_ends_at: Option<DateTime<Utc>>,
    is_project_deleted: bool,
) -> &'static str {
    if is_project_deleted {
        return "project_deleted";
    }
    if !ever_paid && trial_ends_at.is_some_and(|ends| ends <= ended_at) {
        return "trial_ended_unpaid";
    }
    if status != "canceled" {
        return "payment_failed";
    }
    if matches!(
        cancellation_reason,
        Some("payment_failed" | "payment_disputed")
    ) {
        return "payment_failed";
    }
    "canceled"
}

async fn note_test_page_acknowledged_in_welcome_checklist(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) {
    let uid = user_id.to_string().to_ascii_lowercase();
    let Ok(mut tx) = pool.begin().await else {
        return;
    };
    let existing: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "welcomeChecklistState" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE"#,
    )
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await
    .ok();
    let Some(raw_state) = existing else {
        let _ = tx.rollback().await;
        return;
    };
    let mut state = parse_welcome_checklist_state(raw_state.as_ref());
    if state.has_acknowledged_test_page(&uid) {
        let _ = tx.rollback().await;
        return;
    }
    state.test_page_acknowledged_by_user_ids.push(uid);
    let next_json = to_welcome_checklist_state_json(&state);
    if sqlx::query(
        r#"UPDATE "Project"
           SET "welcomeChecklistState" = $2, "updatedAt" = now()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&next_json)
    .execute(&mut *tx)
    .await
    .is_ok()
    {
        let _ = tx.commit().await;
    }
}

fn plan_monthly_amount_usd(plan: Option<&SubscriptionPlan>, plan_id: Option<&str>) -> Option<i64> {
    let (Some(plan), Some(plan_id)) = (plan, plan_id) else {
        return None;
    };
    if plan.is_custom_pricing() {
        return None;
    }
    if plan.yearly_plan_id() == Some(plan_id) {
        plan.yearly_subscription_amount_in_usd()
    } else {
        plan.monthly_subscription_amount_in_usd()
    }
}

// ============================================================================
// 5. Model Hooks for Server-Side Product Analytics (`#15568`)
// ============================================================================

/// Registers additional `on_create_success` hooks for server-side product analytics
/// and activation milestones across `User`, `Monitor`, `Incident`, `StatusPage`,
/// `OnCallDutyPolicy`, `TeamMember`, and `ProjectMilestone`.
pub fn register_product_analytics_hooks(
    registry: &mut PgHookRegistry,
    pool: Option<PgPool>,
    analytics: Arc<SaasAnalytics>,
) -> Result<(), HookRegistryError> {
    for table in [
        "User",
        "Monitor",
        "Incident",
        "StatusPage",
        "OnCallDutyPolicy",
        "TeamMember",
        "ProjectMilestone",
    ] {
        registry.register_additional(
            table,
            Arc::new(ProductAnalyticsModelHooks {
                table,
                pool: pool.clone(),
                analytics: Arc::clone(&analytics),
            }),
        )?;
    }
    Ok(())
}

struct ProductAnalyticsModelHooks {
    table: &'static str,
    pool: Option<PgPool>,
    analytics: Arc<SaasAnalytics>,
}

impl fmt::Debug for ProductAnalyticsModelHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProductAnalyticsModelHooks")
            .field("table", &self.table)
            .finish()
    }
}

fn row_id_str(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(ou_db_pg::relation_id::read)
        .filter(|s| !s.is_empty())
}

fn row_text(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

#[async_trait]
impl ModelHooks for ProductAnalyticsModelHooks {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let props_user_id = on_create
            .create_by
            .props
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let created_by_user_id =
            row_id_str(&created, "createdByUserId").and_then(|s| Uuid::parse_str(&s).ok());
        let actor_user_id = props_user_id.or(created_by_user_id);

        match self.table {
            "User" => {
                if let Some(email) = row_text(&created, "email") {
                    let user_id = row_id_str(&created, "_id").unwrap_or_default();
                    let has_password = created
                        .get("password")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                    let created_at = row_text(&created, "createdAt")
                        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
                        .map(|dt| dt.with_timezone(&Utc))
                        .unwrap_or_else(Utc::now);
                    let attribution = AttributionRow::from_pg_row(&created);
                    self.analytics.on_user_created(
                        self.pool.as_ref(),
                        &user_id,
                        &email,
                        has_password,
                        created_at,
                        &attribution,
                    );
                }
            }
            "Monitor" => {
                let project_id = row_id_str(&created, "projectId").unwrap_or_default();
                if let (Some(pool), Some(uid)) = (self.pool.clone(), actor_user_id) {
                    let mut props = Map::new();
                    props.insert("project_id".to_string(), Value::String(project_id.clone()));
                    props.insert(
                        "monitor_type".to_string(),
                        Value::String(row_text(&created, "monitorType").unwrap_or_default()),
                    );
                    self.analytics.product_analytics.capture_for_user(
                        pool,
                        uid,
                        "server/monitor_created",
                        props,
                    );
                }
                if let (Some(pool), Ok(pid)) = (self.pool.clone(), Uuid::parse_str(&project_id)) {
                    let analytics = Arc::clone(&self.analytics);
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            analytics
                                .reach_milestone(&pool, pid, "first_monitor_created", Utc::now())
                                .await;
                        });
                    }
                }
            }
            "Incident" => {
                if let (Some(pool), Some(uid)) = (self.pool.clone(), actor_user_id) {
                    let mut props = Map::new();
                    props.insert(
                        "project_id".to_string(),
                        Value::String(row_id_str(&created, "projectId").unwrap_or_default()),
                    );
                    self.analytics.product_analytics.capture_for_user(
                        pool,
                        uid,
                        "server/incident_created",
                        props,
                    );
                }
            }
            "StatusPage" => {
                if let (Some(pool), Some(uid)) = (self.pool.clone(), actor_user_id) {
                    let mut props = Map::new();
                    props.insert(
                        "project_id".to_string(),
                        Value::String(row_id_str(&created, "projectId").unwrap_or_default()),
                    );
                    self.analytics.product_analytics.capture_for_user(
                        pool,
                        uid,
                        "server/status_page_created",
                        props,
                    );
                }
            }
            "OnCallDutyPolicy" => {
                if let (Some(pool), Some(uid)) = (self.pool.clone(), actor_user_id) {
                    let mut props = Map::new();
                    props.insert(
                        "project_id".to_string(),
                        Value::String(row_id_str(&created, "projectId").unwrap_or_default()),
                    );
                    self.analytics.product_analytics.capture_for_user(
                        pool,
                        uid,
                        "server/on_call_policy_created",
                        props,
                    );
                }
            }
            "TeamMember" => {
                // Attributed to the inviter (`onCreate.createBy.props.userId`), matching Node.
                if let (Some(pool), Some(inviter_id)) = (self.pool.clone(), props_user_id) {
                    let project_id = on_create
                        .create_by
                        .data
                        .get("projectId")
                        .and_then(ou_db_pg::relation_id::read)
                        .or_else(|| row_id_str(&created, "projectId"))
                        .unwrap_or_default();
                    let has_accepted = created
                        .get("hasAcceptedInvitation")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let mut props = Map::new();
                    props.insert("project_id".to_string(), Value::String(project_id));
                    props.insert(
                        "has_accepted_invitation".to_string(),
                        Value::Bool(has_accepted),
                    );
                    self.analytics.product_analytics.capture_for_user(
                        pool,
                        inviter_id,
                        "server/team_member_invited",
                        props,
                    );
                }
            }
            "ProjectMilestone" => {
                if let (Some(pool), Some(pid), Some(milestone)) = (
                    self.pool.clone(),
                    row_id_str(&created, "projectId").and_then(|s| Uuid::parse_str(&s).ok()),
                    row_text(&created, "milestone"),
                ) {
                    let reached_at = row_text(&created, "reachedAt")
                        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
                        .map(|dt| dt.with_timezone(&Utc))
                        .unwrap_or_else(Utc::now);
                    let analytics = Arc::clone(&self.analytics);
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            analytics
                                .capture_milestone_event(&pool, pid, &milestone, reached_at)
                                .await;
                        });
                    }
                }
            }
            _ => {}
        }

        Ok(created)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_uuid_matches_node_v8_rfc9562_layout() {
        let id = ProductAnalyticsClient::deterministic_uuid("first_payment:proj-1");
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "8");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));
        assert_eq!(
            id,
            ProductAnalyticsClient::deterministic_uuid("first_payment:proj-1")
        );
        assert_ne!(
            id,
            ProductAnalyticsClient::deterministic_uuid("first_payment:proj-2")
        );
    }

    #[test]
    fn google_analytics_client_id_and_campaign_details_match_node() {
        let cid = GoogleAnalyticsMpClient::client_id("user-123");
        let parts: Vec<&str> = cid.split('.').collect();
        assert_eq!(parts.len(), 2);
        assert!(parts[0].parse::<u32>().is_ok());
        assert!(parts[1].parse::<u32>().is_ok());
        assert_eq!(cid, GoogleAnalyticsMpClient::client_id("user-123"));

        // Empty attribution carries no consent signal and no campaign details.
        let empty = AttributionRow::default();
        assert!(!GoogleAnalyticsMpClient::has_attribution(&empty));
        assert!(GoogleAnalyticsMpClient::campaign_details(&empty).is_none());

        // Google Ads click with no UTMs synthesizes google / cpc + gadCampaignId.
        let mut gads = AttributionRow::default();
        gads.click_ids
            .insert("gclid".to_string(), Value::String("abc".to_string()));
        gads.gad_campaign_id = Some("9999".to_string());
        assert!(GoogleAnalyticsMpClient::has_attribution(&gads));
        let details = GoogleAnalyticsMpClient::campaign_details(&gads);
        assert_eq!(
            details,
            Some(Map::from_iter([
                ("source".to_string(), json!("google")),
                ("medium".to_string(), json!("cpc")),
                ("campaign_id".to_string(), json!("9999")),
            ]))
        );

        // Explicit UTMs are capped to 100 chars and preserve utmId over gadCampaignId.
        let long_source = "s".repeat(150);
        let utm = AttributionRow {
            utm_source: Some(long_source),
            utm_medium: Some("email".to_string()),
            utm_id: Some("explicit-id".to_string()),
            gad_campaign_id: Some("ignored-gad".to_string()),
            ..AttributionRow::default()
        };
        let details = GoogleAnalyticsMpClient::campaign_details(&utm);
        assert_eq!(
            details
                .as_ref()
                .and_then(|d| d.get("source"))
                .and_then(Value::as_str)
                .map(str::len),
            Some(100)
        );
        assert_eq!(
            details
                .as_ref()
                .and_then(|d| d.get("campaign_id"))
                .and_then(Value::as_str),
            Some("explicit-id")
        );
    }

    #[test]
    fn google_analytics_purchase_body_includes_consent_and_capped_timestamp() {
        let now = Utc::now();
        let future = now + chrono::Duration::hours(2);
        let purchase = GoogleAnalyticsPurchase {
            user_id: "user-42".to_string(),
            transaction_id: "first_payment:proj-42".to_string(),
            value: 99.0,
            currency: "USD".to_string(),
            plan: "Growth".to_string(),
            occurred_at: future,
            attribution: AttributionRow {
                utm_source: Some("google".to_string()),
                utm_medium: Some("cpc".to_string()),
                utm_campaign: Some("brand".to_string()),
                ..AttributionRow::default()
            },
        };
        let body = GoogleAnalyticsMpClient::build_purchase_body(&purchase, now);
        assert_eq!(body["user_id"], "user-42");
        assert_eq!(
            body["timestamp_micros"],
            json!(now.timestamp_millis() * 1000)
        );
        assert_eq!(body["consent"]["ad_user_data"], "GRANTED");
        assert_eq!(body["consent"]["ad_personalization"], "GRANTED");
        assert_eq!(body["events"][0]["name"], "campaign_details");
        assert_eq!(body["events"][0]["params"]["campaign"], "brand");
        assert_eq!(body["events"][1]["name"], "purchase");
        assert_eq!(
            body["events"][1]["params"]["transaction_id"],
            "first_payment:proj-42"
        );
        assert_eq!(body["events"][1]["params"]["value"], json!(99.0));
        assert_eq!(
            body["events"][1]["params"]["items"][0]["item_name"],
            "Growth"
        );
    }

    #[test]
    fn marketing_event_hashes_lowercased_email_and_builds_v1_envelope() {
        let attr = AttributionRow {
            utm_source: Some("newsletter".to_string()),
            utm_url: Some("https://oneuptime.com/?utm_source=newsletter".to_string()),
            ..AttributionRow::default()
        };
        let ev = build_marketing_event(
            MarketingEventType::SignUp,
            "sign_up:u1",
            Utc::now(),
            Some("  Alice@Example.COM "),
            Some(&attr),
            Map::from_iter([("userId".to_string(), json!("u1"))]),
        );
        assert_eq!(ev["schemaVersion"], json!(1));
        assert_eq!(ev["eventId"], "sign_up:u1");
        assert_eq!(ev["eventType"], "sign_up");
        assert_eq!(ev["email"], "Alice@Example.COM");
        assert_eq!(
            ev["emailHash"],
            json!(hex::encode(Sha256::digest(b"alice@example.com")))
        );
        assert_eq!(ev["attribution"]["utmSource"], "newsletter");
        assert_eq!(
            ev["attribution"]["utmUrl"],
            "https://oneuptime.com/?utm_source=newsletter"
        );
        assert_eq!(ev["data"]["userId"], "u1");
    }
}
