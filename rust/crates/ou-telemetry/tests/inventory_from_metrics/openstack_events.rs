//! What an OpenStack cloud's notifications say happened, read from the logs its collector
//! sends, as Node's ingest read them (`OpenStackNotifications.readOpenStackNotification`
//! in `stampOpenStackLogRecord`).

use crate::harness::{attributes, harness, nanos, Harness, TestResult};
use chrono::{Duration, Utc};
use ou_telemetry::otlp_codec::TABLE_LOG_V3;
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, ProjectPipelineConfig};
use ou_telemetry::pipelines::{DropFilterAction, DropFilterRule};
use serde_json::{json, Value};
use std::sync::Arc;

const CLOUD: [(&str, &str); 1] = [("openstack.cloud.name", "lab")];
const INSTANCE: &str = "1cd8b1e6-41ab-4e40-a4c6-b8b1a7d1f9f0";
const REQUEST: &str = "req-2d6c83a1-8d7d-4f53-a5a2-5cf0f9a5e0c1";
const USER: &str = "0123456789abcdef0123456789abcdef";
const PROJECT: &str = "fedcba9876543210fedcba9876543210";

impl Harness {
    /// The cloud's log lines, which say no time of their own: the collector only saw them.
    async fn cloud_lines(&self, bodies: &[String]) -> TestResult {
        let records: Vec<Value> = bodies
            .iter()
            .map(|body| {
                json!({
                    "observedTimeUnixNano": nanos(Utc::now()),
                    "body": { "stringValue": body },
                })
            })
            .collect();
        self.logs(vec![json!({
            "resource": { "attributes": attributes(&CLOUD) },
            "scopeLogs": [{ "logRecords": records }],
        })])
        .await
    }

    /// The log rows stored whose body holds `needle`.
    async fn stored_lines(&self, needle: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        Ok(self
            .stored(TABLE_LOG_V3)
            .await?
            .into_iter()
            .filter(|row| {
                row["body"]
                    .as_str()
                    .is_some_and(|body| body.contains(needle))
            })
            .collect())
    }

    /// The project drops what the default OpenStack drop filters drop.
    fn drop_routine_notifications(&mut self) {
        let provider = InMemoryPipelineConfigProvider::new();
        provider.set_config(
            self.project_id.clone(),
            ProjectPipelineConfig {
                retention_days: 15,
                log_drop_filters: vec![DropFilterRule {
                    id: "routine".to_string(),
                    name: "OpenStack: routine notifications".to_string(),
                    filter_query: "openstack.event.importance = 'routine'".to_string(),
                    action: DropFilterAction::Drop,
                    sample_percentage: None,
                    sort_order: 0,
                }],
                ..ProjectPipelineConfig::default()
            },
        );
        self.set_pipeline_config(Arc::new(provider));
    }
}

fn attribute<'a>(row: &'a Value, key: &str) -> &'a str {
    row["attributes"][key].as_str().unwrap_or_default()
}

#[tokio::test]
async fn a_notification_sent_as_json_is_stored_with_what_it_says_happened_and_without_its_secrets(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let notification = json!({
        "message_id": "6d3e8f6b-9f4a-4d3d-9a6b-1f1b2a3c4d5e",
        "publisher_id": "nova-compute:compute-01.example.internal",
        "event_type": "instance.create.end",
        "priority": "INFO",
        "timestamp": "2026-10-30 10:00:00.654321",
        "_context_auth_token": "gAAAAABlongfernettokenvalue",
        "payload": { "nova_object.data": {
            "uuid": INSTANCE,
            "display_name": "web-1",
            "host": "compute-01",
            "node": "compute-01.example.internal",
            "state": "active",
            "tenant_id": PROJECT,
            "user_id": USER,
            "request_id": REQUEST,
            "admin_password": "hunter2-hunter2",
            "rabbit_password": "hunter3-hunter3",
            "auth_token": "gAAAAABanothertoken",
        } },
    });
    h.cloud_lines(&[notification.to_string()]).await?;

    let rows = h.stored_lines(INSTANCE).await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    for (key, value) in [
        ("openstack.log.format", "notification"),
        ("openstack.event.type", "instance.create.end"),
        ("openstack.event.priority", "INFO"),
        ("openstack.event.outcome", "succeeded"),
        ("openstack.event.importance", "change"),
        (
            "openstack.event.publisher",
            "nova-compute:compute-01.example.internal",
        ),
        (
            "openstack.event.message_id",
            "6d3e8f6b-9f4a-4d3d-9a6b-1f1b2a3c4d5e",
        ),
        ("openstack.event.part_kind", "Instance"),
        ("openstack.event.part_id", INSTANCE),
        ("openstack.event.part_name", "web-1"),
        ("openstack.service", "nova-compute"),
        ("openstack.host", "compute-01"),
        ("openstack.request_id", REQUEST),
        ("openstack.user_id", USER),
        ("openstack.project_id", PROJECT),
        ("openstack.instance_id", INSTANCE),
    ] {
        assert_eq!(attribute(row, key), value, "{key} of {row}");
    }
    assert_eq!(row["attributes"].get("openstack.event.failure"), None);
    assert_eq!(row["severityNumber"], json!(9), "{row}");
    // When it happened, in the notification's own words, not when the collector saw it.
    assert!(
        row["time"]
            .as_str()
            .is_some_and(|time| time.starts_with("2026-10-30 10:00:00.654")),
        "{row}"
    );
    let body = row["body"].as_str().unwrap_or_default();
    for secret in ["hunter2", "hunter3", "gAAAAAB"] {
        assert!(!body.contains(secret), "{secret} in {body}");
    }
    let stored: Value = serde_json::from_str(body)?;
    // A field that only ever holds a secret goes; one named for one keeps its name.
    let fields = &stored["payload"]["nova_object.data"];
    assert_eq!(fields.get("admin_password"), None);
    assert_eq!(fields.get("auth_token"), None);
    assert_eq!(fields["rabbit_password"], json!("[REDACTED]"));
    assert_eq!(fields["display_name"], json!("web-1"));
    assert_eq!(stored.get("_context_auth_token"), None);
    Ok(())
}

#[tokio::test]
async fn a_failure_in_an_oslo_log_line_is_one_the_failure_alerts_find() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let message = json!({
        "message_id": "8b1c0d2e-3f4a-4b5c-8d6e-7f8091a2b3c4",
        "publisher_id": "nova-conductor:controller",
        "event_type": "compute_task.build_instances.error",
        "priority": "ERROR",
        "timestamp": "2026-10-30 10:00:01.000000",
        "payload": { "nova_object.data": {
            "instance_uuid": INSTANCE,
            "reason": { "nova_object.data": {
                "exception": "NoValidHost",
                "exception_message": "No valid host was found. There are not enough hosts available.",
            } },
        } },
    });
    let line = format!(
        "2026-10-30 10:00:01.123 4242 ERROR oslo.messaging.notification.compute_task.build_instances.error \
         [{REQUEST} {USER} {PROJECT} - - -] {message}"
    );
    h.cloud_lines(&[line]).await?;

    let rows = h.stored_lines(INSTANCE).await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    for (key, value) in [
        ("openstack.log.format", "oslo"),
        ("openstack.log.level", "ERROR"),
        (
            "openstack.logger",
            "oslo.messaging.notification.compute_task.build_instances.error",
        ),
        ("openstack.event.type", "compute_task.build_instances.error"),
        ("openstack.event.outcome", "failed"),
        ("openstack.event.importance", "change"),
        ("openstack.event.failure", "scheduling"),
        ("openstack.event.exception", "NoValidHost"),
        (
            "openstack.event.reason",
            "No valid host was found. There are not enough hosts available.",
        ),
        ("openstack.event.part_kind", "Instance"),
        ("openstack.event.part_id", INSTANCE),
        ("openstack.service", "nova-conductor"),
        ("openstack.host", "controller"),
        ("openstack.request_id", REQUEST),
        ("openstack.instance_id", INSTANCE),
    ] {
        assert_eq!(attribute(row, key), value, "{key} of {row}");
    }
    assert_eq!(row["severityNumber"], json!(17), "{row}");
    let body = row["body"].as_str().unwrap_or_default();
    assert!(
        body.starts_with("2026-10-30 10:00:01.123 4242 ERROR oslo.messaging.notification."),
        "{body}"
    );
    assert!(
        body.contains("\"event_type\":\"compute_task.build_instances.error\""),
        "{body}"
    );
    Ok(())
}

#[tokio::test]
async fn what_says_nothing_happened_is_dropped_by_the_default_filter_and_a_change_is_kept(
) -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    h.drop_routine_notifications();
    let at = (Utc::now() - Duration::seconds(5))
        .format("%Y-%m-%d %H:%M:%S%.6f")
        .to_string();
    let routine = json!({
        "event_type": "compute.metrics.update",
        "publisher_id": "nova-compute:compute-01",
        "priority": "INFO",
        "timestamp": at,
        "payload": { "nova_object.data": { "host": "compute-01", "routine-marker": "kept-out" } },
    });
    let change = json!({
        "event_type": "instance.power_off.end",
        "publisher_id": "nova-compute:compute-01",
        "priority": "INFO",
        "timestamp": at,
        "payload": { "nova_object.data": { "uuid": INSTANCE, "display_name": "web-1" } },
    });
    h.cloud_lines(&[routine.to_string(), change.to_string()])
        .await?;

    assert!(h.stored_lines("kept-out").await?.is_empty());
    let kept = h.stored_lines(INSTANCE).await?;
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(attribute(&kept[0], "openstack.event.importance"), "change");
    Ok(())
}
