//! What an OpenStack cloud's notifications say happened, read from the logs its collector
//! sends, as Node's ingest read them (`OpenStackNotifications.readOpenStackNotification`
//! in `stampOpenStackLogRecord`).

use crate::harness::{attributes, harness, nanos, on_each_server, Harness, TestResult};
use chrono::{DateTime, Duration, SubsecRound, Utc};
use ou_telemetry::kept_times::keep_fixed_times;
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
        self.lines_of(&CLOUD, bodies).await
    }

    /// Log lines of `resource`, which say no time of their own.
    async fn lines_of(&self, resource: &[(&str, &str)], bodies: &[String]) -> TestResult {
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
            "resource": { "attributes": attributes(resource) },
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

    /// Forgets what the recorder kept in the server's cache for each cloud of the project: what
    /// it knows of each cloud, and the feed lines of each batch, by the ids of its changes.
    async fn forget_recorded(&self, batches: &[&[&str]]) -> TestResult {
        let clouds = self
            .rows(r#"SELECT "_id" FROM "OpenStackCloud" WHERE "projectId" = $1"#)
            .await?;
        let mut keys = Vec::new();
        for cloud in clouds {
            let id = cloud["_id"].as_str().unwrap_or_default();
            for namespace in [
                "openstack-event-pending-state",
                "openstack-event-nova-notifying",
                "openstack-event-nova-versioned",
            ] {
                keys.push(format!("{namespace}-{id}"));
            }
            keys.push(format!("openstack-event-feed-hour:{id}"));
            for batch in batches {
                keys.push(format!("openstack-event-feed-{id}:{}", hash_of(batch)));
                for message_id in *batch {
                    keys.push(format!(
                        "openstack-event-probe-action-{id}:{}",
                        hash_of(&[message_id])
                    ));
                }
            }
        }
        self.forget_keys(&keys).await;
        Ok(())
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
    keep_fixed_times();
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
    h.forget_recorded(&[&["6d3e8f6b-9f4a-4d3d-9a6b-1f1b2a3c4d5e"]])
        .await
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
    h.forget_recorded(&[&["8b1c0d2e-3f4a-4b5c-8d6e-7f8091a2b3c4"]])
        .await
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
        "message_id": "m-30",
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
    h.forget_recorded(&[&["m-30"]]).await
}

const REGION: (&str, &str) = ("openstack.region.name", "RegionOne");
const SERVER_STATUS: &str = "openstack_nova_server_status";

/// A notification of Nova's about one instance, at `at`.
fn instance_notification(
    message_id: &str,
    event_type: &str,
    at: DateTime<Utc>,
    fields: Value,
    priority: &str,
) -> String {
    json!({
        "message_id": message_id,
        "publisher_id": "nova-compute:compute-01",
        "event_type": event_type,
        "priority": priority,
        "timestamp": at.format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
        "payload": { "nova_object.data": fields },
    })
    .to_string()
}

/// The hash the recorder keys what it has done by (`hashOf`).
fn hash_of(values: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(values.join("\n").as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn time_of(row: &Value, column: &str) -> Option<DateTime<Utc>> {
    row[column]
        .as_str()
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| at.with_timezone(&Utc))
}

#[tokio::test]
async fn a_cloud_s_notifications_reach_its_feed_its_change_events_and_its_parts_state_dates(
) -> TestResult {
    on_each_server(a_cloud_s_notifications).await
}

async fn a_cloud_s_notifications(h: Harness) -> TestResult {
    let web_1 = [
        REGION,
        ("uuid", "i-1"),
        ("name", "web-1"),
        ("status", "ACTIVE"),
    ];
    h.scrape(&CLOUD, &[(SERVER_STATUS, 0.0, &web_1)]).await?;
    let cloud = h
        .row(r#"SELECT "_id" FROM "OpenStackCloud" WHERE "projectId" = $1"#)
        .await?;
    let cloud_id = cloud["_id"].as_str().unwrap_or_default().to_string();

    // Two minutes ago web-1 was stopped. A minute ago web-2 failed to build, and no scrape
    // has listed web-2 yet. Its start is a step on the way, and on no feed.
    let stopped_at = (Utc::now() - Duration::minutes(2)).trunc_subsecs(3);
    let failed_at = (Utc::now() - Duration::minutes(1)).trunc_subsecs(3);
    let batch = [
        instance_notification(
            "m-1",
            "instance.power_off.end",
            stopped_at,
            json!({ "uuid": "i-1", "display_name": "web-1", "user_id": USER }),
            "INFO",
        ),
        instance_notification(
            "m-2",
            "instance.create.error",
            failed_at,
            json!({
                "uuid": "i-2",
                "display_name": "web-2",
                "fault": { "nova_object.data": {
                    "exception": "NoValidHost",
                    "exception_message": "No valid host was found.",
                } },
            }),
            "ERROR",
        ),
        instance_notification(
            "m-3",
            "instance.create.start",
            failed_at - Duration::seconds(30),
            json!({ "uuid": "i-2", "display_name": "web-2" }),
            "INFO",
        ),
    ];
    let region_logs = [CLOUD[0], REGION];
    h.lines_of(&region_logs, &batch).await?;

    // A line each on the cloud's feed for what happened, the failure in red, in the order
    // it happened, posted when it happened.
    let feed_sql = r#"SELECT "feedInfoInMarkdown", "displayColor", "postedAt"
        FROM "OpenStackCloudFeed"
        WHERE "projectId" = $1 AND "openStackCloudFeedEventType" = 'LifecycleEvent'
        ORDER BY "postedAt""#;
    let lines = h.rows(feed_sql).await?;
    assert_eq!(lines.len(), 2, "{lines:?}");
    let said = |row: &Value| {
        row["feedInfoInMarkdown"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    assert!(
        said(&lines[0]).contains("Instance web-1: stopped"),
        "{}",
        said(&lines[0])
    );
    assert!(said(&lines[0]).contains(USER), "{}", said(&lines[0]));
    assert_eq!(lines[0]["displayColor"], json!("#3b82f6"));
    assert_eq!(time_of(&lines[0], "postedAt"), Some(stopped_at));
    assert!(
        said(&lines[1]).contains("Instance web-2: create failed: No valid host was found."),
        "{}",
        said(&lines[1])
    );
    assert_eq!(lines[1]["displayColor"], json!("#ef4444"));

    // A change event each, about the cloud and the part, when it happened.
    let changes: Vec<Value> = h
        .stored("ChangeEventV1")
        .await?
        .into_iter()
        .filter(|row| row["eventType"] == json!("openstack-event"))
        .collect();
    assert_eq!(changes.len(), 2, "{changes:?}");
    let stopped = changes
        .iter()
        .find(|row| row["title"] == json!("Instance web-1: stopped"))
        .ok_or("no change event for web-1")?;
    for (key, value) in [
        ("oneuptime.resource.type", "OpenStackCloud"),
        ("oneuptime.resource.id", cloud_id.as_str()),
        ("cloud.provider", "openstack"),
        ("cloud.resource_id", "i-1"),
        ("openstack.event.part_kind", "Instance"),
        ("oneuptime.change.status", "succeeded"),
        ("resource.openstack.cloud.name", "lab"),
        ("cloud.region", "RegionOne"),
    ] {
        assert_eq!(
            stopped["attributes"][key],
            json!(value),
            "{key} of {stopped}"
        );
    }
    assert!(
        stopped["time"].as_str().is_some_and(
            |time| time.starts_with(&stopped_at.format("%Y-%m-%d %H:%M:%S").to_string())
        ),
        "{stopped}"
    );

    // web-1's state date is when it stopped, not when a scrape noticed.
    let part_sql = |id: &str| {
        format!(
            r#"SELECT "stateChangedAt" FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "kind" = 'Instance' AND "externalId" = '{id}'"#
        )
    };
    assert_eq!(
        time_of(&h.row(&part_sql("i-1")).await?, "stateChangedAt"),
        Some(stopped_at)
    );

    // The next scrape lists web-2, and its date is when it failed.
    let web_2 = [
        REGION,
        ("uuid", "i-2"),
        ("name", "web-2"),
        ("status", "ERROR"),
    ];
    h.scrape(
        &CLOUD,
        &[(SERVER_STATUS, 0.0, &web_1), (SERVER_STATUS, 0.0, &web_2)],
    )
    .await?;
    assert_eq!(
        time_of(&h.row(&part_sql("i-2")).await?, "stateChangedAt"),
        Some(failed_at)
    );

    // The same batch sent again puts nothing on the feed twice.
    h.lines_of(&region_logs, &batch).await?;
    assert_eq!(h.rows(feed_sql).await?.len(), 2);

    h.forget_recorded(&[&["m-1", "m-2"]]).await?;
    Ok(())
}

#[tokio::test]
async fn what_a_cloud_says_twice_is_on_its_feed_once() -> TestResult {
    on_each_server(what_a_cloud_says_twice).await
}

async fn what_a_cloud_says_twice(h: Harness) -> TestResult {
    let at = (Utc::now() - Duration::minutes(1)).trunc_subsecs(3);
    let created = json!({ "uuid": "i-3", "display_name": "web-3" });
    // Nova with notification_format = both: the newer form is read, the older left out.
    h.cloud_lines(&[
        instance_notification("m-10", "instance.create.end", at, created.clone(), "INFO"),
        json!({
            "message_id": "m-11",
            "publisher_id": "compute.compute-01",
            "event_type": "compute.instance.create.end",
            "priority": "INFO",
            "timestamp": at.format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
            "payload": { "instance_id": "i-3", "display_name": "web-3" },
        })
        .to_string(),
    ])
    .await?;
    // A probe's reading of what Nova itself says already is left out.
    let probe_action = |message_id: &str| {
        instance_notification(
            message_id,
            "instance.reboot.error",
            at,
            json!({ "uuid": "i-3", "display_name": "web-3" }),
            "ERROR",
        )
    };
    h.cloud_lines(&[probe_action("os-instance-actions/i-3/req-1/failed")])
        .await?;
    let lines_sql = r#"SELECT "feedInfoInMarkdown" FROM "OpenStackCloudFeed"
        WHERE "projectId" = $1 AND "openStackCloudFeedEventType" = 'LifecycleEvent'"#;
    let lines = h.rows(lines_sql).await?;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0]["feedInfoInMarkdown"]
            .as_str()
            .is_some_and(|line| line.contains("(`instance.create.end`)")),
        "{lines:?}"
    );

    // A cloud whose Nova says nothing has its probe's readings, each once.
    let quiet = [("openstack.cloud.name", "quiet")];
    let reading = probe_action("os-instance-actions/i-9/req-2/failed");
    h.lines_of(&quiet, std::slice::from_ref(&reading)).await?;
    h.lines_of(&quiet, std::slice::from_ref(&reading)).await?;
    let all = h.rows(lines_sql).await?;
    assert_eq!(all.len(), 2, "{all:?}");

    h.forget_recorded(&[&["m-10"], &["os-instance-actions/i-9/req-2/failed"]])
        .await?;
    Ok(())
}
