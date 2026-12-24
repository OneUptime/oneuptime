//! The bridge from OneUptime AI's closed-loop events (`ou_ai::ClosedLoopEventPublisher`) to the
//! MCP event broadcaster, so the coding agents subscribed to `/mcp/events` or `/mcp/webhooks`
//! receive the events OneUptime AI emits (`fix.verified`, `fix.regressed`, `pr.ci_failed`,
//! `deploy.regressed`, `insight.code_fault`), as Node's producers sent them through
//! `McpEventBroadcaster.publish*` (#14408).

use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::{ClosedLoopEventNotification, ClosedLoopEventPublisher};
use ou_config::{should_block_private_addresses, AppConfig, EnvSource, FeatureSet};
use ou_http_kit::SsrfPolicy;
use ou_mcp::event_broadcaster::{
    default_webhook_ssrf_policy, CiFailureInput, CodeFaultInsightInput, DeployRegressionInput,
    FixProductionVerdict, FixVerdictInput, McpEventBroadcaster,
};
use serde_json::{Map, Value};

use crate::datastores::Datastores;

/// Publishes OneUptime AI's closed-loop events on the MCP event broadcaster: to the SSE
/// subscribers of this server, to the other servers through Valkey, and to the project's agent
/// webhooks.
#[derive(Debug, Clone)]
pub struct McpClosedLoopEventPublisher {
    broadcaster: Arc<McpEventBroadcaster>,
}

impl McpClosedLoopEventPublisher {
    /// A publisher on `broadcaster`.
    pub fn new(broadcaster: Arc<McpEventBroadcaster>) -> Self {
        Self { broadcaster }
    }
}

/// What OneUptime AI publishes its closed-loop events with, on `broadcaster`.
pub fn publisher(broadcaster: Arc<McpEventBroadcaster>) -> Arc<dyn ClosedLoopEventPublisher> {
    Arc::new(McpClosedLoopEventPublisher::new(broadcaster))
}

/// The same for the background jobs, which serve no subscriber of their own: the servers that
/// do hear of the events through the cache every one shares. None where MCP is switched off.
pub fn publisher_for_jobs(
    config: &AppConfig,
    datastores: &Datastores,
) -> Option<Arc<dyn ClosedLoopEventPublisher>> {
    config.enabled_features.contains(&FeatureSet::Mcp).then(|| {
        publisher(Arc::new(
            McpEventBroadcaster::new()
                .with_cache_and_pubsub(
                    datastores.cache_backend(),
                    Some(datastores.atomic_cache()),
                    Some(datastores.pubsub_backend()),
                )
                .with_dashboard_client_url(format!("{}/dashboard", config.base_url())),
        ))
    })
}

/// Where an agent's webhook may be: on the public internet. Where projects are strangers to the
/// operator, as on OneUptime Cloud, a refusal does not say what a name was found to be
/// (`DataSourceEgressGuard.shouldIncludeResolutionDetail`).
pub(crate) fn agent_webhook_addresses(env: &EnvSource) -> SsrfPolicy {
    let is_billed = crate::billing_enabled(env);
    SsrfPolicy {
        opaque_errors: should_block_private_addresses(env, is_billed, &mut Vec::new()),
        ..default_webhook_ssrf_policy()
    }
}

fn detail_text(details: &Map<String, Value>, key: &str) -> Option<String> {
    details
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToString::to_string)
}

fn detail_number(details: &Map<String, Value>, key: &str) -> Option<u64> {
    details.get(key).and_then(Value::as_u64)
}

fn detail_texts(details: &Map<String, Value>, key: &str) -> Vec<String> {
    details
        .get(key)
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[async_trait]
impl ClosedLoopEventPublisher for McpClosedLoopEventPublisher {
    async fn publish(&self, event: ClosedLoopEventNotification) {
        let details = &event.details;
        match event.event_type.as_str() {
            "fix.verified" | "fix.regressed" => {
                let status = if event.event_type == "fix.verified" {
                    FixProductionVerdict::Verified
                } else {
                    FixProductionVerdict::Regressed
                };
                self.broadcaster
                    .publish_fix_verdict(FixVerdictInput {
                        project_id: event.project_id.clone(),
                        status,
                        pull_request_record_id: detail_text(details, "pullRequestRecordId"),
                        pull_request_number: event.pull_request_number,
                        pull_request_url: event.pull_request_url.clone(),
                        ai_run_id: detail_text(details, "aiRunId"),
                        service_id: event.service_id.clone(),
                        service_name: event.service_name.clone(),
                        code_repository_id: event.code_repository_id.clone(),
                        repository_full_name: event.repository_full_name.clone(),
                        summary: event.summary.clone(),
                        details: event.details.clone(),
                        deep_link_url: None,
                        is_private_record: event.is_private_record,
                        event_id: None,
                    })
                    .await;
            }
            "pr.ci_failed" => {
                let Some(pull_request_number) = event.pull_request_number else {
                    tracing::warn!(
                        project_id = %event.project_id,
                        "A pr.ci_failed event without a pull request number was not published."
                    );
                    return;
                };
                self.broadcaster
                    .publish_ci_failure(CiFailureInput {
                        project_id: event.project_id.clone(),
                        pull_request_number,
                        pull_request_url: event.pull_request_url.clone(),
                        pull_request_record_id: detail_text(details, "pullRequestRecordId"),
                        ai_run_id: detail_text(details, "aiRunId"),
                        service_id: event.service_id.clone(),
                        service_name: event.service_name.clone(),
                        code_repository_id: event.code_repository_id.clone(),
                        repository_full_name: event.repository_full_name.clone(),
                        failing_check_names: detail_texts(details, "failingCheckNames"),
                        head_sha: detail_text(details, "headSha"),
                        attempt_number: detail_number(details, "attemptNumber"),
                        max_attempts: detail_number(details, "maxAttempts"),
                        failure_summary: Some(event.summary.clone())
                            .filter(|summary| !summary.trim().is_empty()),
                        deep_link_url: None,
                        is_private_record: event.is_private_record,
                        event_id: None,
                    })
                    .await;
            }
            "deploy.regressed" => {
                let Some(insight_id) = detail_text(details, "insightId") else {
                    tracing::warn!(
                        project_id = %event.project_id,
                        "A deploy.regressed event without an insight was not published."
                    );
                    return;
                };
                self.broadcaster
                    .publish_deploy_regression(DeployRegressionInput {
                        project_id: event.project_id.clone(),
                        insight_id,
                        change_id: detail_text(details, "changeId"),
                        service_id: event.service_id.clone(),
                        service_name: event.service_name.clone(),
                        code_repository_id: event.code_repository_id.clone(),
                        repository_full_name: event.repository_full_name.clone(),
                        pull_request_number: event.pull_request_number,
                        pull_request_url: event.pull_request_url.clone(),
                        severity: event.severity.clone(),
                        title: Some(event.summary.clone())
                            .filter(|summary| !summary.trim().is_empty()),
                        reasons: detail_texts(details, "reasons"),
                        commit_sha: detail_text(details, "commitSha"),
                        version: detail_text(details, "version"),
                        previous_version: detail_text(details, "previousVersion"),
                        environment: detail_text(details, "environment"),
                        deep_link_url: None,
                        is_private_record: event.is_private_record,
                        event_id: None,
                    })
                    .await;
            }
            "insight.code_fault" => {
                let Some(insight_id) = detail_text(details, "insightId") else {
                    tracing::warn!(
                        project_id = %event.project_id,
                        "An insight.code_fault event without an insight was not published."
                    );
                    return;
                };
                self.broadcaster
                    .publish_code_fault_insight(CodeFaultInsightInput {
                        project_id: event.project_id.clone(),
                        insight_id,
                        insight_type: detail_text(details, "insightType"),
                        severity: event.severity.clone(),
                        service_id: event.service_id.clone(),
                        service_name: event.service_name.clone(),
                        code_repository_id: event.code_repository_id.clone(),
                        repository_full_name: event.repository_full_name.clone(),
                        title: detail_text(details, "title"),
                        summary: Some(event.summary.clone())
                            .filter(|summary| !summary.trim().is_empty()),
                        telemetry_exception_id: detail_text(details, "telemetryExceptionId"),
                        trace_id: detail_text(details, "traceId"),
                        occurrence_count: detail_number(details, "occurrenceCount"),
                        deep_link_url: None,
                        is_private_record: event.is_private_record,
                        event_id: None,
                    })
                    .await;
            }
            other => {
                tracing::warn!(
                    project_id = %event.project_id,
                    event_type = other,
                    "A closed-loop event of an unknown type was not published."
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_mcp::{McpClosedLoopEventType, McpEventFilter};
    use serde_json::json;
    use std::time::Duration;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn subscribe(
        broadcaster: &McpEventBroadcaster,
        project_id: &str,
    ) -> Result<ou_mcp::event_broadcaster::McpSseSubscription, String> {
        broadcaster
            .register_sse_subscriber(project_id, McpEventFilter::default(), None)
            .map_err(|refusal| refusal.message().to_string())
    }

    fn notification(event_type: &str, project_id: &str) -> ClosedLoopEventNotification {
        let mut details = Map::new();
        details.insert("insightId".to_string(), json!("insight-1"));
        details.insert("aiRunId".to_string(), json!("run-1"));
        ClosedLoopEventNotification {
            event_type: event_type.to_string(),
            project_id: project_id.to_string(),
            service_id: Some("service-1".to_string()),
            service_name: Some("checkout".to_string()),
            code_repository_id: None,
            repository_full_name: Some("acme/checkout".to_string()),
            pull_request_number: Some(42),
            pull_request_url: Some("https://github.com/acme/checkout/pull/42".to_string()),
            severity: Some("high".to_string()),
            summary: "The fix regressed in production".to_string(),
            details,
            is_private_record: false,
        }
    }

    #[tokio::test]
    async fn an_ai_event_reaches_the_projects_mcp_event_subscribers() -> TestResult {
        let broadcaster = Arc::new(McpEventBroadcaster::new());
        let mut subscription = subscribe(&broadcaster, "project-1")?;
        let mut other_project = subscribe(&broadcaster, "project-2")?;
        let publisher = McpClosedLoopEventPublisher::new(Arc::clone(&broadcaster));

        publisher
            .publish(notification("fix.regressed", "project-1"))
            .await;

        let event = tokio::time::timeout(Duration::from_secs(5), subscription.recv())
            .await?
            .ok_or("the subscriber received no event")?;
        assert_eq!(event.event_type, McpClosedLoopEventType::FixRegressed);
        assert_eq!(event.project_id, "project-1");
        assert_eq!(event.pull_request_number, Some(42));
        assert_eq!(event.summary, "The fix regressed in production");
        assert_eq!(
            event.details.get("aiRunId").and_then(Value::as_str),
            Some("run-1")
        );
        // Another project's subscriber hears nothing.
        assert!(
            tokio::time::timeout(Duration::from_millis(100), other_project.recv())
                .await
                .is_err()
        );
        Ok(())
    }

    /// An agent's webhook is on the public internet everywhere, and OneUptime Cloud does not tell
    /// its customers which names its own network knows.
    #[test]
    fn a_refused_webhook_says_what_its_name_is_only_where_the_operator_is_no_stranger() {
        for (setting, is_kept) in [
            (("BILLING_ENABLED", "false"), false),
            (("BILLING_ENABLED", "true"), true),
            (("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true"), true),
            (("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true"), false),
        ] {
            let policy = agent_webhook_addresses(&EnvSource::from_pairs([setting]));
            assert_eq!(policy.opaque_errors, is_kept, "{setting:?}");
            assert!(!policy.allow_private_networks && policy.allowlist.is_empty());
        }
    }

    #[tokio::test]
    async fn every_event_type_ai_emits_is_published_with_its_type() -> TestResult {
        let broadcaster = Arc::new(McpEventBroadcaster::new());
        let mut subscription = subscribe(&broadcaster, "project-1")?;
        let publisher = McpClosedLoopEventPublisher::new(Arc::clone(&broadcaster));
        for (event_type, expected) in [
            ("fix.verified", McpClosedLoopEventType::FixVerified),
            ("pr.ci_failed", McpClosedLoopEventType::PrCiFailed),
            ("deploy.regressed", McpClosedLoopEventType::DeployRegressed),
            (
                "insight.code_fault",
                McpClosedLoopEventType::InsightCodeFault,
            ),
        ] {
            publisher
                .publish(notification(event_type, "project-1"))
                .await;
            let event = tokio::time::timeout(Duration::from_secs(5), subscription.recv())
                .await?
                .ok_or("the subscriber received no event")?;
            assert_eq!(event.event_type, expected, "{event_type}");
        }
        // An unknown type is not published.
        publisher
            .publish(notification("made.up", "project-1"))
            .await;
        assert!(
            tokio::time::timeout(Duration::from_millis(100), subscription.recv())
                .await
                .is_err()
        );
        Ok(())
    }
}
