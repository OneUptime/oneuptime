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

pub(super) use crate::welcome_checklist::{
    parse_welcome_checklist_state, to_welcome_checklist_state_json,
};
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, SecondsFormat, Utc};
pub(super) use ou_auth::attribution::SignUpAttribution;
pub(super) use ou_billing::{SubscriptionPlan, SubscriptionPlans};
pub(super) use ou_config::EnvSource;
pub(super) use ou_db_pg::{
    DbError, HookContext, HookRegistryError, ModelHooks, OnCreate, PgHookRegistry, PgRow,
};
pub(super) use ou_jobs::{EnqueueJob, PgJobQueue};
pub(super) use ou_workers::queues::QueueName;
pub(super) use reqwest::Client;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sha2::{Digest, Sha256};
pub(super) use sqlx::{PgPool, Row};
pub(super) use std::fmt;
pub(super) use std::sync::Arc;
pub(super) use std::time::Duration;
pub(super) use uuid::Uuid;

mod facade_hooks;
#[cfg(test)]
mod tests;

pub use facade_hooks::*;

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

#[cfg(test)]
mod extra_unit_tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use ou_auth::attribution::UtmAttribution;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn attribution_product_analytics_marketing_and_ga4_clients_work_end_to_end(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let sign_up = SignUpAttribution {
            utm: UtmAttribution {
                utm_source: Some("google".into()),
                utm_medium: Some("cpc".into()),
                utm_campaign: Some("spring".into()),
                utm_term: Some("uptime".into()),
                utm_content: Some("ad1".into()),
                utm_id: Some("cid-1".into()),
                utm_source_platform: Some("gads".into()),
                utm_creative_format: Some("text".into()),
                utm_marketing_tactic: Some("retarget".into()),
                gad_source: Some("1".into()),
                gad_campaign_id: Some("gcamp-9".into()),
                utm_url: Some("https://oneuptime.com/?utm_source=google".into()),
            },
            click_ids: Some(Map::from_iter([("gclid".into(), json!("click-123"))])),
            first_touch: Some(Map::from_iter([("utmSource".into(), json!("direct"))])),
        };
        let row = AttributionRow::from_sign_up_attribution(&sign_up);
        for key in [
            "utmSource",
            "utmMedium",
            "utmCampaign",
            "utmTerm",
            "utmContent",
            "utmId",
            "utmSourcePlatform",
            "utmCreativeFormat",
            "utmMarketingTactic",
            "gadSource",
            "gadCampaignId",
            "utmUrl",
        ] {
            assert!(row.property(key).is_some(), "missing {key}");
        }
        assert!(row.property("unknown").is_none());
        let utm_props = row.utm_analytics_properties();
        assert_eq!(utm_props.get("utm_source"), Some(&json!("google")));
        let mkt_attr = row.to_marketing_attribution();
        assert_eq!(mkt_attr["utmSource"], "google");
        assert_eq!(
            mkt_attr["utmUrl"],
            "https://oneuptime.com/?utm_source=google"
        );

        assert!(hash_email(None).is_none());
        assert!(hash_email(Some("   ")).is_none());
        let h1 = hash_email(Some(" Alice@Example.COM "));
        let h2 = hash_email(Some("alice@example.com"));
        assert_eq!(h1, h2);

        let now = Utc::now();
        let ev = build_marketing_event(
            MarketingEventType::SignUp,
            "ev-1",
            now,
            Some("alice@example.com"),
            Some(&row),
            Map::from_iter([("plan".into(), json!("Growth"))]),
        );
        assert_eq!(ev["eventId"], "ev-1");
        assert_eq!(ev["email"], "alice@example.com");
        assert!(ev["emailHash"].as_str().is_some());

        // Local Axum receiver for PostHog /capture/ and GA4 /mp/collect
        let app = Router::new()
            .route(
                "/capture/",
                post(|body: String| async move {
                    if body.contains("fail-ev") {
                        (StatusCode::INTERNAL_SERVER_ERROR, "boom")
                    } else {
                        (StatusCode::OK, r#"{"status":1}"#)
                    }
                }),
            )
            .route(
                "/mp/collect",
                post(|body: String| async move {
                    if body.contains("tx-fail") {
                        (StatusCode::BAD_GATEWAY, "err")
                    } else {
                        (StatusCode::NO_CONTENT, "")
                    }
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // ProductAnalyticsClient
        let mut env = EnvSource::new();
        env.set("ANALYTICS_KEY", "phc_test_key");
        env.set("ANALYTICS_HOST", &base);
        let pa = ProductAnalyticsClient::from_env(&env);
        assert!(pa.is_configured());
        assert!(format!("{pa:?}").contains("has_api_key"));
        assert!(!ProductAnalyticsClient::default().is_configured());
        assert_eq!(ProductAnalyticsClient::deterministic_uuid("k").len(), 36);
        let ok_ev = ProductAnalyticsEvent {
            event: "project_created".into(),
            distinct_id: "alice@example.com".into(),
            properties: Map::from_iter([("k".into(), json!(1))]),
            deduplication_key: Some("dedup-1".into()),
            timestamp: Some(now),
        };
        assert!(pa.send_capture(&ok_ev).await.map_err(|e| e.to_string())?);
        let bad_ev = ProductAnalyticsEvent {
            event: "fail-ev".into(),
            ..ok_ev.clone()
        };
        assert!(pa.send_capture(&bad_ev).await.is_err());
        assert!(!ProductAnalyticsClient::default()
            .send_capture(&ok_ev)
            .await
            .map_err(|e| e.to_string())?);
        pa.capture(ok_ev);

        // MarketingWebhookConfig & Dispatcher
        let mut m_env = EnvSource::new();
        m_env.set("MARKETING_WEBHOOK_URL", "https://hooks.example.com/mkt");
        let m_mis = MarketingWebhookConfig::from_env(&m_env);
        assert!(m_mis.is_misconfigured());
        assert!(!m_mis.is_configured());
        assert!(format!("{m_mis:?}").contains("has_webhook_url"));
        m_env.set("MARKETING_WEBHOOK_SECRET", "s3cr3t");
        let disp = MarketingEventDispatcher::from_env(&m_env);
        assert!(disp.is_configured());

        // GoogleAnalyticsMpClient
        let mut ga_env = EnvSource::new();
        ga_env.set("BILLING_ENABLED", "true");
        ga_env.set("GOOGLE_TAG_MANAGER_ENABLED", "true");
        ga_env.set("GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET", "ga-sec");
        let mut ga_cfg = GoogleAnalyticsMpConfig::from_env(&ga_env);
        assert!(format!("{ga_cfg:?}").contains("has_api_secret"));
        ga_cfg.endpoint_url = format!("{base}/mp/collect");
        let ga = GoogleAnalyticsMpClient::new(ga_cfg.clone());
        assert!(format!("{ga:?}").contains("GoogleAnalyticsMpClient"));
        assert!(!GoogleAnalyticsMpClient::default().is_configured());
        assert!(GoogleAnalyticsMpClient::from_env(&ga_env).is_configured());
        assert!(ga.is_configured());
        assert!(GoogleAnalyticsMpClient::has_attribution(&row));
        assert!(!GoogleAnalyticsMpClient::has_attribution(
            &AttributionRow::default()
        ));
        assert!(GoogleAnalyticsMpClient::campaign_details(&AttributionRow::default()).is_none());
        let gads_only = AttributionRow {
            click_ids: Map::from_iter([
                ("gclid".into(), json!("abc")),
                ("gbraid".into(), json!(true)),
                ("wbraid".into(), json!(null)),
            ]),
            gad_campaign_id: Some("camp-77".into()),
            ..AttributionRow::default()
        };
        let details =
            GoogleAnalyticsMpClient::campaign_details(&gads_only).ok_or("gads details")?;
        assert_eq!(details.get("source"), Some(&json!("google")));
        assert_eq!(details.get("campaign_id"), Some(&json!("camp-77")));
        let gads_num = AttributionRow {
            click_ids: Map::from_iter([("gclid".into(), json!(123))]),
            ..AttributionRow::default()
        };
        assert!(GoogleAnalyticsMpClient::campaign_details(&gads_num).is_some());

        let purchase = GoogleAnalyticsPurchase {
            user_id: "u-1".into(),
            transaction_id: "tx-ok".into(),
            plan: "Growth".into(),
            value: 99.0,
            currency: "USD".into(),
            occurred_at: now,
            attribution: row,
        };
        assert!(ga
            .send_purchase(&purchase)
            .await
            .map_err(|e| e.to_string())?);
        let unattr = GoogleAnalyticsPurchase {
            attribution: AttributionRow::default(),
            ..purchase.clone()
        };
        assert!(!ga.send_purchase(&unattr).await.map_err(|e| e.to_string())?);
        let fail_p = GoogleAnalyticsPurchase {
            transaction_id: "tx-fail".into(),
            ..purchase.clone()
        };
        assert!(ga.send_purchase(&fail_p).await.is_err());

        // Unreachable endpoint scrubs api_secret from error
        let dead_ga = GoogleAnalyticsMpClient::new(GoogleAnalyticsMpConfig {
            endpoint_url: "http://127.0.0.1:1/mp/collect".into(),
            ..ga_cfg
        });
        let dead_err = dead_ga
            .send_purchase(&purchase)
            .await
            .err()
            .unwrap_or_default();
        assert!(dead_err.contains("failed to send purchase"));
        assert!(!dead_err.contains("ga-sec"));

        ga.send_purchase_in_background(purchase);
        Ok(())
    }
}
