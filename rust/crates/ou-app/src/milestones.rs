//! Server-side product analytics sink for activation milestones (`ProductAnalytics.ts`,
//! `ProjectMilestoneService.ts`, #14805).
//!
//! Posts newly reached `activation/<milestone>` events to PostHog (`{ANALYTICS_HOST}/capture/`)
//! with a deterministic RFC 9562 UUIDv8 deduplication key, `source = "oneuptime-server"`,
//! `edition` (`cloud` | `enterprise` | `community`), `project_id`, `plan`, `milestone`, and
//! `seconds_since_project_created`.
//!
//! Returns `None` from [`PostHogMilestoneAnalytics::from_env`] when `ANALYTICS_KEY` or
//! `ANALYTICS_HOST` is unset (default on self-hosted installations) so nothing is sent externally.

use std::time::Duration;

use async_trait::async_trait;
use chrono::SecondsFormat;
use ou_config::EnvSource;
use ou_db_pg::milestones::{
    deterministic_uuid_v8, MilestoneAnalyticsEvent, MilestoneAnalyticsSink,
};
use ou_http_kit::{trusting_process_roots, MeasuredRequestExt};
use reqwest::Client;
use serde_json::{json, Map, Value};

/// Server edition string reported on analytics events (`ProjectMilestoneService.getEdition`).
pub fn analytics_edition(is_billing_enabled: bool, is_enterprise_edition: bool) -> &'static str {
    if is_billing_enabled {
        "cloud"
    } else if is_enterprise_edition {
        "enterprise"
    } else {
        "community"
    }
}

/// PostHog HTTP capture sink for newly reached activation milestones (`ProductAnalytics.capture`).
#[derive(Clone)]
pub struct PostHogMilestoneAnalytics {
    client: Client,
    capture_url: String,
    api_key: String,
    edition: &'static str,
}

impl std::fmt::Debug for PostHogMilestoneAnalytics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostHogMilestoneAnalytics")
            .field("capture_url", &self.capture_url)
            .field("edition", &self.edition)
            .finish()
    }
}

impl PostHogMilestoneAnalytics {
    /// Builds a PostHog sink from explicit parameters (used by tests and `from_env`).
    pub fn new(
        analytics_host: impl AsRef<str>,
        analytics_key: impl Into<String>,
        edition: &'static str,
    ) -> Self {
        let host = analytics_host.as_ref().trim().trim_end_matches('/');
        let capture_url = format!("{host}/capture/");
        let client = trusting_process_roots(Client::builder())
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        Self {
            client,
            capture_url,
            api_key: analytics_key.into(),
            edition,
        }
    }

    /// Reads `ANALYTICS_KEY` and `ANALYTICS_HOST` from `env`; returns `None` when either is unset.
    pub fn from_env(
        env: &EnvSource,
        is_billing_enabled: bool,
        is_enterprise_edition: bool,
    ) -> Option<Self> {
        let key = env.get_non_empty("ANALYTICS_KEY")?;
        let host = env.get_non_empty("ANALYTICS_HOST")?;
        let edition = analytics_edition(is_billing_enabled, is_enterprise_edition);
        Some(Self::new(host, key, edition))
    }

    /// Builds the exact PostHog `/capture/` JSON body for `event`.
    pub fn build_payload(&self, event: &MilestoneAnalyticsEvent) -> Value {
        let mut properties = Map::new();
        properties.insert(
            "source".to_owned(),
            Value::String("oneuptime-server".to_owned()),
        );
        properties.insert(
            "project_id".to_owned(),
            Value::String(event.project_id.clone()),
        );
        properties.insert("plan".to_owned(), Value::String(event.plan.clone()));
        properties.insert("edition".to_owned(), Value::String(self.edition.to_owned()));
        properties.insert(
            "milestone".to_owned(),
            Value::String(event.milestone.as_str().to_owned()),
        );
        if let Some(seconds) = event.seconds_since_project_created {
            properties.insert("seconds_since_project_created".to_owned(), json!(seconds));
        }

        json!({
            "api_key": self.api_key,
            "event": event.event_name,
            "distinct_id": event.distinct_id,
            "uuid": deterministic_uuid_v8(&event.deduplication_key),
            "timestamp": event.reached_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            "properties": properties,
        })
    }
}

#[async_trait]
impl MilestoneAnalyticsSink for PostHogMilestoneAnalytics {
    async fn capture(&self, event: MilestoneAnalyticsEvent) {
        if event.distinct_id.trim().is_empty() {
            return;
        }
        let payload = self.build_payload(&event);
        match self
            .client
            .post(&self.capture_url)
            .json(&payload)
            .send_measured()
            .await
        {
            Ok(resp) if resp.status().is_success() => {}
            Ok(resp) => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                tracing::error!(
                    event = %event.event_name,
                    status = %status,
                    body = %body,
                    "ProductAnalytics capture failed for milestone event"
                );
            }
            Err(err) => {
                tracing::error!(
                    event = %event.event_name,
                    error = %err,
                    "ProductAnalytics capture failed for milestone event"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use ou_db_pg::milestones::ActivationMilestone;

    #[test]
    fn from_env_is_none_without_both_analytics_settings() {
        let empty = EnvSource::from_pairs(Vec::<(&str, &str)>::new());
        assert!(PostHogMilestoneAnalytics::from_env(&empty, false, false).is_none());
        assert!(PostHogMilestoneAnalytics::from_env(
            &EnvSource::from_pairs([("ANALYTICS_KEY", "phc_test")]),
            true,
            false,
        )
        .is_none());
        let configured = PostHogMilestoneAnalytics::from_env(
            &EnvSource::from_pairs([
                ("ANALYTICS_KEY", "phc_test"),
                ("ANALYTICS_HOST", "https://us.i.posthog.com/"),
            ]),
            true,
            false,
        );
        assert!(configured.is_some());
        if let Some(sink) = configured {
            assert_eq!(sink.capture_url, "https://us.i.posthog.com/capture/");
            assert_eq!(sink.edition, "cloud");
        }
    }

    #[test]
    fn payload_matches_node_posthog_shape() {
        let sink = PostHogMilestoneAnalytics::new("https://ph.test", "phc_key", "cloud");
        let reached_at = Utc
            .with_ymd_and_hms(2026, 12, 20, 8, 0, 0)
            .single()
            .unwrap_or_else(Utc::now);
        let payload = sink.build_payload(&MilestoneAnalyticsEvent {
            event_name: "activation/first_monitor_created".to_owned(),
            distinct_id: "owner@acme.test".to_owned(),
            project_id: "11111111-2222-4333-8444-555555555555".to_owned(),
            milestone: ActivationMilestone::FirstMonitorCreated,
            plan: "Growth".to_owned(),
            reached_at,
            seconds_since_project_created: Some(120),
            deduplication_key:
                "activation:11111111-2222-4333-8444-555555555555:first_monitor_created".to_owned(),
        });
        assert_eq!(payload["api_key"], "phc_key");
        assert_eq!(payload["event"], "activation/first_monitor_created");
        assert_eq!(payload["distinct_id"], "owner@acme.test");
        assert_eq!(
            payload["uuid"],
            deterministic_uuid_v8(
                "activation:11111111-2222-4333-8444-555555555555:first_monitor_created"
            )
        );
        assert_eq!(payload["timestamp"], "2026-12-20T08:00:00.000Z");
        assert_eq!(payload["properties"]["source"], "oneuptime-server");
        assert_eq!(payload["properties"]["edition"], "cloud");
        assert_eq!(payload["properties"]["plan"], "Growth");
        assert_eq!(payload["properties"]["milestone"], "first_monitor_created");
        assert_eq!(payload["properties"]["seconds_since_project_created"], 120);
    }
}
