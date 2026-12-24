//! What Proxmox VE's own notifications say of a cluster (#17965), through the ingest and on a live
//! PostgreSQL: how the last backup of each guest went, and when the cluster last sent one.

use crate::harness::{attributes, harness, says, Harness, TestResult};
use chrono::{DateTime, Duration, SubsecRound, Utc};
use ou_telemetry::otlp_codec::TABLE_LOG_V3;
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, ProjectPipelineConfig};
use ou_telemetry::pipelines::{DropFilterAction, DropFilterRule};
use serde_json::{json, Value};
use std::sync::Arc;

const CLUSTER: [(&str, &str); 2] = [
    ("proxmox.cluster.name", "pve-prod"),
    ("proxmox.node.name", "pve1"),
];

const BACKUPS: &str = r#"SELECT "vmid", "lastBackupAt", "lastBackupStatus", "lastBackupBytes",
      "lastBackupDurationSeconds", "lastSuccessfulBackupAt"
    FROM "ProxmoxResource" WHERE "projectId" = $1 AND "kind" = 'Guest' ORDER BY "vmid""#;

const HEARD: &str = r#"SELECT "lastNotificationAt" FROM "ProxmoxCluster" WHERE "projectId" = $1"#;

/// The time to the second, as Proxmox VE sends one.
fn this_second() -> DateTime<Utc> {
    Utc::now().trunc_subsecs(0)
}

/// A time as PostgreSQL writes it in JSON.
fn written(time: DateTime<Utc>) -> Value {
    json!(time.format("%Y-%m-%dT%H:%M:%S+00:00").to_string())
}

/// The message of a job: a row for each of its guests, and more text before and after them.
fn message_of(rows: &[&str]) -> String {
    let mut lines = vec![
        "job errors",
        "Details",
        "=======",
        "VMID    Name        Status    Time         Size        Filename",
    ];
    lines.extend(rows);
    lines.extend([
        "",
        "Total running time: 1h 5m 53s",
        "Total size: 18.4 GiB",
        "",
        "Logs",
        "====",
        "vzdump 100 102 --mode snapshot --storage pbs-offsite",
        "100     web-01      ok        1s           1 B         not-a-row-of-the-table",
    ]);
    lines.join("\n")
}

impl Harness {
    /// A notification, as the webhook target of a cluster's setup guide sends it.
    async fn notify(
        &self,
        kind: &str,
        severity: &str,
        message: &str,
        sent_at: DateTime<Utc>,
    ) -> TestResult {
        self.logs(vec![json!({
            "resource": { "attributes": attributes(&CLUSTER) },
            "scopeLogs": [{
                "scope": { "name": "proxmox-ve-notifications" },
                "logRecords": [{
                    "timeUnixNano": format!("{}000000000", sent_at.timestamp()),
                    "body": { "stringValue": message },
                    "attributes": attributes(&[
                        ("pve.notification.type", kind),
                        ("pve.notification.severity", severity),
                        ("pve.notification.title", "vzdump backup status (pve1)"),
                        ("pve.notification.job_id", "backup-6c6a2f1e-2b4d"),
                    ]),
                }],
            }],
        })])
        .await
    }

    /// Two virtual machines and a container of the cluster, as an agent's scrape finds them.
    async fn with_guests(self) -> Result<Self, Box<dyn std::error::Error>> {
        let web = ("id", "qemu/100");
        let db = ("id", "qemu/102");
        let dns = ("id", "lxc/104");
        self.scrape(
            &CLUSTER[..1],
            &[
                ("pve_up", 1.0, &[web]),
                ("pve_guest_info", 1.0, &[web, ("name", "web-01")]),
                ("pve_up", 1.0, &[db]),
                ("pve_guest_info", 1.0, &[db, ("name", "db-01")]),
                ("pve_up", 1.0, &[dns]),
                ("pve_guest_info", 1.0, &[dns, ("name", "dns 1")]),
            ],
        )
        .await?;
        Ok(self)
    }
}

#[tokio::test]
async fn a_backup_job_s_notification_says_how_the_backup_of_each_guest_went() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?).with_guests().await?;
    let good = "100     web-01      ok        1h 3m 32s    18.4 GiB    vzdump-qemu-100.vma.zst";
    let failed = "102     db-01       err       41s          0 B         null";
    let not_reached = "104     dns 1       todo      0s           0 B         null";
    let unknown = "555     gone        ok        1s           1 B         vzdump-qemu-555.vma.zst";
    let ended = this_second() - Duration::hours(6);
    let rows = [good, failed, not_reached, unknown];
    h.notify("vzdump", "error", &message_of(&rows), ended)
        .await?;

    assert_eq!(
        h.rows(BACKUPS).await?,
        [
            json!({
                "vmid": 100, "lastBackupStatus": "ok", "lastBackupAt": written(ended),
                "lastSuccessfulBackupAt": written(ended), "lastBackupDurationSeconds": 3812,
                "lastBackupBytes": 19_756_849_562_i64,
            }),
            json!({
                "vmid": 102, "lastBackupStatus": "failed", "lastBackupAt": written(ended),
                "lastSuccessfulBackupAt": null, "lastBackupDurationSeconds": 41,
                "lastBackupBytes": 0,
            }),
            json!({
                "vmid": 104, "lastBackupStatus": "failed", "lastBackupAt": written(ended),
                "lastSuccessfulBackupAt": null, "lastBackupDurationSeconds": 0,
                "lastBackupBytes": 0,
            }),
        ]
    );

    // The log line keeps what Proxmox VE sent, and its severity.
    let stored = h.stored(TABLE_LOG_V3).await?;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0]["severityText"], "Error");
    assert_eq!(stored[0]["severityNumber"], 17);
    assert_eq!(stored[0]["body"], message_of(&rows));
    let attributes = stored[0]["attributes"].as_object();
    let own: Vec<&String> = attributes
        .into_iter()
        .flat_map(|attributes| attributes.keys())
        .filter(|key| key.starts_with("pve."))
        .collect();
    assert_eq!(
        own,
        [
            "pve.notification.job_id",
            "pve.notification.severity",
            "pve.notification.title",
            "pve.notification.type",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_late_notification_replaces_no_newer_result_and_a_failure_keeps_the_last_good_backup(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?).with_guests().await?;
    let now = this_second();
    let hours_ago = |hours| now - Duration::hours(hours);
    let night = |result: &str, minutes: i64| {
        message_of(&[&format!(
            "100     web-01      {result}       {minutes}m    1 GiB    vzdump-qemu-100.vma.zst"
        )])
    };
    let last = |result: &str, minutes: i64, ended, last_good| {
        json!({
            "lastBackupStatus": result, "lastBackupDurationSeconds": minutes * 60,
            "lastBackupAt": written(ended), "lastSuccessfulBackupAt": written(last_good),
        })
    };
    // In the order in which they arrive.
    for (result, minutes, ended, expected) in [
        ("ok", 1, 50, last("ok", 1, hours_ago(50), hours_ago(50))),
        (
            "err",
            2,
            26,
            last("failed", 2, hours_ago(26), hours_ago(50)),
        ),
        ("ok", 3, 40, last("failed", 2, hours_ago(26), hours_ago(40))),
        (
            "err",
            4,
            30,
            last("failed", 2, hours_ago(26), hours_ago(40)),
        ),
        ("ok", 5, 60, last("failed", 2, hours_ago(26), hours_ago(40))),
        ("ok", 6, 2, last("ok", 6, hours_ago(2), hours_ago(2))),
    ] {
        h.notify("vzdump", "info", &night(result, minutes), hours_ago(ended))
            .await?;
        says(&h.rows(BACKUPS).await?[0], &expected);
    }
    // The other guests were in none of the jobs.
    says(
        &h.rows(BACKUPS).await?[1],
        &json!({"vmid": 102, "lastBackupAt": null, "lastBackupStatus": null}),
    );
    Ok(())
}

#[tokio::test]
async fn every_notification_says_that_the_cluster_sends_them() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?).with_guests().await?;
    let now = this_second();
    let hours_ago = |hours| now - Duration::hours(hours);
    says(&h.row(HEARD).await?, &json!({"lastNotificationAt": null}));
    for (kind, sent, newest) in [
        ("fencing", 5, 5),
        ("system-mail", 3, 3),
        // Late.
        ("vzdump", 4, 3),
        ("package-updates", 1, 1),
    ] {
        h.notify(kind, "notice", "The node 'pve3' failed.", hours_ago(sent))
            .await?;
        let expected = json!({"lastNotificationAt": written(hours_ago(newest))});
        says(&h.row(HEARD).await?, &expected);
    }
    // Only a notification does.
    h.log(&CLUSTER, "a log line of the node").await?;
    says(
        &h.row(HEARD).await?,
        &json!({"lastNotificationAt": written(hours_ago(1))}),
    );
    // No other kind of notification tells of backups, whatever its message holds.
    let table = message_of(&["100     web-01      ok        1s    1 B    f"]);
    h.notify("system-mail", "info", &table, hours_ago(1))
        .await?;
    says(&h.rows(BACKUPS).await?[0], &json!({"lastBackupAt": null}));
    Ok(())
}

/// A result from the future would keep every later one out.
#[tokio::test]
async fn a_cluster_whose_clock_runs_ahead_is_heard_now() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?).with_guests().await?;
    let failed = message_of(&["100     web-01      err       1s    0 B    null"]);
    let ahead = Utc::now() + Duration::days(40);
    h.notify("vzdump", "error", &failed, ahead).await?;
    let is_past = r#"SELECT "lastBackupAt" <= now() AS "isPast" FROM "ProxmoxResource"
        WHERE "projectId" = $1 AND "vmid" = 100"#;
    says(&h.row(is_past).await?, &json!({"isPast": true}));
    let good = message_of(&["100     web-01      ok        1s    1 B    f"]);
    let is_heard = Utc::now() + Duration::seconds(2);
    h.notify("vzdump", "info", &good, is_heard).await?;
    says(
        &h.rows(BACKUPS).await?[0],
        &json!({"lastBackupStatus": "ok"}),
    );
    Ok(())
}

#[tokio::test]
async fn what_a_project_does_not_store_counts_too() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?).with_guests().await?;
    let provider = InMemoryPipelineConfigProvider::default();
    provider.set_config(
        h.project_id.clone(),
        ProjectPipelineConfig {
            retention_days: 15,
            log_drop_filters: vec![DropFilterRule {
                id: "backups".to_string(),
                name: "Backup jobs".to_string(),
                filter_query: "pve.notification.type = 'vzdump'".to_string(),
                action: DropFilterAction::Drop,
                sample_percentage: None,
                sort_order: 0,
            }],
            ..ProjectPipelineConfig::default()
        },
    );
    h.set_pipeline_config(Arc::new(provider));
    let good = message_of(&["100     web-01      ok        1s    1 B    f"]);
    let ended = this_second() - Duration::hours(1);
    h.notify("vzdump", "info", &good, ended).await?;
    assert!(h.stored(TABLE_LOG_V3).await?.is_empty());
    says(
        &h.rows(BACKUPS).await?[0],
        &json!({"lastBackupStatus": "ok"}),
    );
    says(
        &h.row(HEARD).await?,
        &json!({"lastNotificationAt": written(ended)}),
    );
    Ok(())
}

#[tokio::test]
async fn a_result_that_cannot_be_written_refuses_no_logs() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?).with_guests().await?;
    sqlx::query(r#"ALTER TABLE "ProxmoxResource" DROP COLUMN "lastBackupBytes""#)
        .execute(&h.pool)
        .await?;
    let good = message_of(&["100     web-01      ok        1s    1 B    f"]);
    let ended = this_second() - Duration::hours(1);
    h.notify("vzdump", "info", &good, ended).await?;
    assert_eq!(h.stored(TABLE_LOG_V3).await?.len(), 1);
    // What can be written is.
    says(
        &h.row(HEARD).await?,
        &json!({"lastNotificationAt": written(ended)}),
    );
    Ok(())
}
