//! Product analytics sink for `/docs/feedback` and `/docs/search/found-nothing`
//! (parity with `packages/App/FeatureSet/Docs/Utils/DocsAnalytics.ts`,
//! `DocsFeedback.ts`, `DocsSearchReport.ts`, and `Common/Types/Analytics/ProductEvent.ts`).
//!
//! Only dispatches where product analytics is configured (`ANALYTICS_KEY` + `ANALYTICS_HOST`
//! on OneUptime Cloud, or an injected [`DocsAnalyticsSink`]). Production dispatch uses a
//! bounded fire-and-forget PostHog HTTP capture client so unauthenticated traffic can never
//! accumulate unbounded in-memory state.

use async_trait::async_trait;
use ou_config::EnvSource;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::{scrub_search_query_pii, DocsFeedbackAnswer};

/// PostHog event name for "Was this page helpful?" (`ProductEventName.DocsFeedbackGiven`).
pub const DOCS_FEEDBACK_GIVEN_EVENT: &str = "docs/feedback_given";

/// PostHog event name for a docs search with zero results (`ProductEventName.DocsSearchFoundNothing`).
pub const DOCS_SEARCH_FOUND_NOTHING_EVENT: &str = "docs/search_found_nothing";

/// Maximum length of token properties (`PRODUCT_EVENT_TOKEN_MAX_LENGTH` in `ProductEvent.ts`).
pub const PRODUCT_EVENT_TOKEN_MAX_LENGTH: usize = 60;

/// Maximum concurrent in-flight PostHog HTTP captures per [`PostHogDocsAnalyticsSink`].
/// Events arriving while all permits are occupied are dropped with a warning rather than
/// buffering unbounded memory.
pub const POSTHOG_MAX_IN_FLIGHT_CAPTURES: usize = 64;

/// HTTP timeout for outbound PostHog `/capture/` requests.
const POSTHOG_CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);

/// Edition string attached to docs product analytics events (`DocsAnalytics.getEdition()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DocsEdition {
    /// OneUptime Cloud (`BILLING_ENABLED=true`).
    Cloud,
    /// Self-hosted Enterprise (`ONEUPTIME_EDITION=enterprise` without billing).
    Enterprise,
    /// Self-hosted Community (default).
    #[default]
    Community,
}

impl DocsEdition {
    /// Reads the edition from `env` exactly as `DocsAnalytics.getEdition()` does:
    /// `BILLING_ENABLED` -> `"cloud"`, else `ONEUPTIME_EDITION=enterprise` -> `"enterprise"`,
    /// else `"community"`.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        if env.parse_switch("BILLING_ENABLED", false, true, &mut warnings) {
            return Self::Cloud;
        }
        if env
            .get_non_empty("ONEUPTIME_EDITION")
            .is_some_and(|ed| ed.eq_ignore_ascii_case("enterprise"))
        {
            return Self::Enterprise;
        }
        Self::Community
    }

    /// Wire value for the `edition` property.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cloud => "cloud",
            Self::Enterprise => "enterprise",
            Self::Community => "community",
        }
    }

    /// Whether Cloud-only properties (such as scrubbed search words) may be sent.
    pub const fn is_cloud(self) -> bool {
        matches!(self, Self::Cloud)
    }
}

/// Normalizes a code-chosen token property (`toProductEventToken` in `ProductEvent.ts`):
/// lowercased, any char outside `[a-z0-9_./-]` replaced by `_`, cut to `max_length`
/// UTF-16 code units.
pub fn to_product_event_token(value: &str, max_length: usize) -> String {
    let normalized: String = value
        .to_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '_' | '.' | '/' | '-')
            {
                ch
            } else {
                '_'
            }
        })
        .collect();
    ou_config::js::utf16_prefix(&normalized, max_length).to_string()
}

/// One docs product analytics event ready for dispatch to a [`DocsAnalyticsSink`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsAnalyticsEvent {
    /// Catalog event name (`docs/feedback_given` or `docs/search_found_nothing`).
    pub event: &'static str,
    /// Event-specific properties already filtered through the catalog rules.
    pub properties: Map<String, Value>,
    /// Human-readable description logged if delivery fails (`"Docs feedback"` etc.).
    pub what: &'static str,
}

impl DocsAnalyticsEvent {
    /// Builds a `docs/feedback_given` event matching `DocsFeedback.toEventProperties`.
    pub fn feedback_given(answer: &DocsFeedbackAnswer, edition: DocsEdition) -> Self {
        let mut properties = Map::new();
        properties.insert(
            "page".to_string(),
            Value::String(to_product_event_token(
                &answer.page,
                PRODUCT_EVENT_TOKEN_MAX_LENGTH,
            )),
        );
        properties.insert("is_helpful".to_string(), Value::Bool(answer.is_helpful));
        if let Some(reason) = answer.reason.as_deref().filter(|r| !r.is_empty()) {
            properties.insert(
                "reason".to_string(),
                Value::String(to_product_event_token(
                    reason,
                    PRODUCT_EVENT_TOKEN_MAX_LENGTH,
                )),
            );
        }
        properties.insert(
            "edition".to_string(),
            Value::String(edition.as_str().to_string()),
        );
        properties.insert(
            "language".to_string(),
            Value::String(answer.language.clone()),
        );
        Self {
            event: DOCS_FEEDBACK_GIVEN_EVENT,
            properties,
            what: "Docs feedback",
        }
    }

    /// Builds a `docs/search_found_nothing` event matching `DocsSearchReport.toEventProperties`.
    ///
    /// On OneUptime Cloud (`edition.is_cloud()`), includes PII-scrubbed `query` words
    /// (omitted if scrubbing leaves nothing). On self-hosted editions, `query` is omitted.
    pub fn search_found_nothing(
        trimmed_query: &str,
        query_length: usize,
        language: &str,
        edition: DocsEdition,
    ) -> Self {
        let mut properties = Map::new();
        properties.insert("query_length".to_string(), json!(query_length));
        if edition.is_cloud() {
            let scrubbed = scrub_search_query_pii(trimmed_query);
            if !scrubbed.is_empty() {
                properties.insert("query".to_string(), Value::String(scrubbed));
            }
        }
        properties.insert(
            "edition".to_string(),
            Value::String(edition.as_str().to_string()),
        );
        properties.insert("language".to_string(), Value::String(language.to_string()));
        Self {
            event: DOCS_SEARCH_FOUND_NOTHING_EVENT,
            properties,
            what: "A docs search that found nothing",
        }
    }

    /// Serializes the exact PostHog `/capture/` JSON body matching `DocsAnalytics.capture`:
    /// anonymous per-event UUID `distinct_id`, `source: "oneuptime-docs"`, and
    /// `$process_person_profile: false`.
    pub fn to_posthog_capture_body(&self, api_key: &str) -> Value {
        let mut properties = Map::new();
        properties.insert(
            "source".to_string(),
            Value::String("oneuptime-docs".to_string()),
        );
        properties.insert("$process_person_profile".to_string(), Value::Bool(false));
        for (k, v) in &self.properties {
            properties.insert(k.clone(), v.clone());
        }
        json!({
            "api_key": api_key,
            "event": self.event,
            "distinct_id": Uuid::new_v4().to_string(),
            "properties": properties,
        })
    }
}

/// Sink that delivers docs product analytics events (`DocsAnalytics.capture`).
#[async_trait]
pub trait DocsAnalyticsSink: Send + Sync {
    /// Delivers a single analytics event. Must never fail the caller's HTTP request.
    async fn capture(&self, event: DocsAnalyticsEvent);
}

/// Production PostHog HTTP capture sink (`POST {ANALYTICS_HOST}/capture/`).
///
/// Uses a bounded semaphore (`POSTHOG_MAX_IN_FLIGHT_CAPTURES`) with non-blocking
/// fire-and-forget dispatch so unauthenticated bursts never block handlers or grow memory
/// without bound.
#[derive(Debug, Clone)]
pub struct PostHogDocsAnalyticsSink {
    capture_url: String,
    api_key: String,
    client: reqwest::Client,
    in_flight: Arc<Semaphore>,
}

impl PostHogDocsAnalyticsSink {
    /// Builds a PostHog capture sink targeting `{analytics_host}/capture/` with `analytics_key`.
    pub fn new(analytics_host: impl Into<String>, analytics_key: impl Into<String>) -> Self {
        Self::with_max_in_flight(
            analytics_host,
            analytics_key,
            POSTHOG_MAX_IN_FLIGHT_CAPTURES,
        )
    }

    /// Builds a PostHog capture sink with an explicit concurrent in-flight request bound.
    pub fn with_max_in_flight(
        analytics_host: impl Into<String>,
        analytics_key: impl Into<String>,
        max_in_flight: usize,
    ) -> Self {
        let host = analytics_host.into();
        let trimmed = host.trim().trim_end_matches('/');
        let capture_url = format!("{trimmed}/capture/");
        let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .timeout(POSTHOG_CAPTURE_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self {
            capture_url,
            api_key: analytics_key.into(),
            client,
            in_flight: Arc::new(Semaphore::new(max_in_flight.max(1))),
        }
    }

    /// Builds the PostHog capture sink from `env` when both `ANALYTICS_HOST` and
    /// `ANALYTICS_KEY` are set and non-empty.
    pub fn from_env(env: &EnvSource) -> Option<Self> {
        let key = env.get_non_empty("ANALYTICS_KEY")?;
        let host = env.get_non_empty("ANALYTICS_HOST")?;
        Some(Self::new(host, key))
    }

    /// The resolved PostHog capture endpoint URL (`{host}/capture/`).
    #[cfg(any(test, feature = "testing"))]
    pub fn capture_url(&self) -> &str {
        &self.capture_url
    }
}

#[async_trait]
impl DocsAnalyticsSink for PostHogDocsAnalyticsSink {
    async fn capture(&self, event: DocsAnalyticsEvent) {
        let Ok(permit) = Arc::clone(&self.in_flight).try_acquire_owned() else {
            tracing::warn!(
                target: "ou_frontend_host::docs::analytics",
                event = event.event,
                "Dropping docs analytics event: capture concurrency limit reached"
            );
            return;
        };
        let payload = event.to_posthog_capture_body(&self.api_key);
        let url = self.capture_url.clone();
        let client = self.client.clone();
        let what = event.what;
        tokio::spawn(async move {
            let _permit = permit;
            match client.post(&url).json(&payload).send().await {
                Ok(resp) if resp.status().is_success() => {}
                Ok(resp) => {
                    tracing::error!(
                        target: "ou_frontend_host::docs::analytics",
                        status = resp.status().as_u16(),
                        "{what} could not be sent: HTTP {}",
                        resp.status()
                    );
                }
                Err(err) => {
                    tracing::error!(
                        target: "ou_frontend_host::docs::analytics",
                        error = %err,
                        "{what} could not be sent"
                    );
                }
            }
        });
    }
}
