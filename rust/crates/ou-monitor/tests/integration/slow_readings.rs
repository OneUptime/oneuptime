//! "Stopped Reporting" of what a probe reads less often than the monitor's window is long. A window
//! between two readings is empty, and nothing is wrong with the resource.

use crate::anomalies::Project;
use crate::silent_series::list;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// What a probe reads, and how a monitor watches one of it or all.
struct Kind {
    monitor_type: &'static str,
    config_key: &'static str,
    /// The field with the name of the one that is watched.
    one: &'static str,
    table: &'static str,
    /// The column with the name it sends, and the attribute it sends it in.
    named_by: [&'static str; 2],
    /// The metric every reading of it has.
    sends: &'static str,
}

const KINDS: [Kind; 4] = [
    Kind {
        monitor_type: monitor_type::HOST,
        config_key: "hostMonitor",
        one: "hostIdentifier",
        table: "Host",
        named_by: ["hostIdentifier", "resource.host.name"],
        sends: "system.memory.usage",
    },
    Kind {
        monitor_type: monitor_type::VMWARE,
        config_key: "vmwareMonitor",
        one: "vcenterIdentifier",
        table: "VMwareVCenter",
        named_by: ["name", "resource.vmware.vcenter.name"],
        sends: "vcenter.datacenter.cpu.limit",
    },
    Kind {
        monitor_type: monitor_type::XCP_NG,
        config_key: "xcpNgMonitor",
        one: "poolIdentifier",
        table: "XcpNgPool",
        named_by: ["poolIdentifier", "resource.xcp_ng.pool.id"],
        sends: "xcp_pool_connected",
    },
    Kind {
        monitor_type: monitor_type::OPENSTACK,
        config_key: "openstackMonitor",
        one: "cloudIdentifier",
        table: "OpenStackCloud",
        named_by: ["name", "resource.openstack.cloud.name"],
        sends: "openstack_identity_up",
    },
];

const NAME: &str = "edge-1";

impl Kind {
    /// Lists one that a probe reads every 30 minutes.
    async fn list(&self, project: &Project) -> TestResult {
        let times = [project.now - ChronoDuration::days(30), project.now];
        let listed_in = [self.table, self.named_by[0], "lastSeenAt"];
        list(project, listed_in, NAME, times, false).await?;
        let (read_every, value) = if self.table == "XcpNgPool" {
            let connection = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "XcpNgConnection"
                     ("_id", "version", "projectId", "name", "connectionType", "address",
                      "collectionIntervalInMinutes")
                   VALUES ($1, 1, $2, 'XO', 'XenOrchestra', 'https://xo.example.com', 30)"#,
            )
            .bind(connection)
            .bind(project.seeded.project_id)
            .execute(&project.pool)
            .await?;
            ("xcpNgConnectionId", format!("'{connection}'"))
        } else {
            ("collectionIntervalInMinutes", "30".to_string())
        };
        let read_by_a_probe = format!(
            r#"UPDATE "{}" SET "collectionMethod" = 'Probe', "{read_every}" = {value}"#,
            self.table
        );
        sqlx::query(sqlx::AssertSqlSafe(read_by_a_probe))
            .execute(&project.pool)
            .await?;
        Ok(())
    }

    /// A reading of it.
    async fn read(&self, project: &Project, at: DateTime<Utc>) -> TestResult {
        let sent = json!({
            "name": self.sends,
            "metricPointType": "Gauge",
            "value": 7.0,
            "attributes": { self.named_by[1]: NAME },
        });
        let row = project.row(Uuid::new_v4(), "time", at, sent);
        project.insert("MetricItemV3", &[row]).await?;
        let seen = format!(r#"UPDATE "{}" SET "lastSeenAt" = $1"#, self.table);
        sqlx::query(sqlx::AssertSqlSafe(seen))
            .bind(at + ChronoDuration::seconds(20))
            .execute(&project.pool)
            .await?;
        Ok(())
    }

    /// A monitor that alerts when no `metric` came in ten minutes, of this one or of any of them:
    /// "Stopped Reporting" for what every reading has.
    async fn without(
        &self,
        project: &Project,
        metric: &str,
        for_all: bool,
    ) -> Result<Uuid, TestError> {
        let by_name: &[&str] = if for_all { &self.named_by[1..] } else { &[] };
        let mut config = json!({
            "rollingTime": "Past 10 Minutes",
            "metricViewConfig": {
                "queryConfigs": [{
                    "metricAliasData": { "metricVariable": "a" },
                    "metricQueryData": {
                        "filterData": { "metricName": metric, "aggegationType": "Count" },
                        "groupByAttributeKeys": by_name,
                    }
                }],
                "formulaConfigs": []
            }
        });
        if !for_all {
            config[self.one] = json!(NAME);
        }
        let nothing_came: Value = json!({
            "checkOn": "Metric Value",
            "filterType": "Less Than",
            "value": 0,
            "metricMonitorOptions": { "metricAlias": "a", "onNoDataPolicy": "Trigger" }
        });
        project
            .monitor(self.monitor_type, (self.config_key, config), nothing_came)
            .await
    }
}

/// A probe reads a host, a vCenter, a pool and a cloud every 30 minutes for two hours, and no
/// monitor alerts, of one of them or of all. Then the readings stop: once two are missing each of
/// the monitors opens an incident, and resolves it with the next reading.
#[tokio::test]
async fn what_is_read_every_half_an_hour_has_stopped_when_its_readings_do() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let mut monitors = Vec::new();
    for kind in &KINDS {
        kind.list(&project).await?;
        for for_all in [false, true] {
            let monitor = kind.without(&project, kind.sends, for_all).await?;
            monitors.push((format!("{} of all: {for_all}", kind.table), monitor));
        }
    }

    let start = project.now;
    // Checks by the minute, some of them one minute after a reading.
    for (minute, is_read, opened, resolved) in [
        (1, true, 0, 0),
        (12, false, 0, 0),
        (29, false, 0, 0),
        (31, true, 0, 0),
        (45, false, 0, 0),
        (61, true, 0, 0),
        (75, false, 0, 0),
        (91, true, 0, 0),
        (119, false, 0, 0),
        (121, true, 0, 0),
        // The last one was at 120. That of 150 is missing, and at 185 the one of 180 too.
        (155, false, 0, 0),
        (183, false, 0, 0),
        (187, false, 1, 0),
        (200, false, 0, 0),
        (211, true, 0, 1),
        (235, false, 0, 0),
    ] {
        let now = start + ChronoDuration::minutes(minute);
        if is_read {
            for kind in &KINDS {
                kind.read(&project, now - ChronoDuration::minutes(1))
                    .await?;
            }
        }
        for (watched, monitor) in &monitors {
            let judged = project.judge(*monitor, now).await?;
            assert_eq!(
                (
                    judged.incidents_opened.len(),
                    judged.incidents_resolved.len()
                ),
                (opened, resolved),
                "{watched}, minute {minute}"
            );
        }
    }
    Ok(())
}

/// A reading without what a monitor looks at says enough: that something is gone is told after the
/// first such reading, once, and not only when readings are missing.
#[tokio::test]
async fn what_a_reading_no_longer_has_is_missed_at_once() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let mut monitors = Vec::new();
    for kind in &KINDS {
        kind.list(&project).await?;
        for for_all in [false, true] {
            let monitor = kind.without(&project, "no.longer.sent", for_all).await?;
            monitors.push((format!("{} of all: {for_all}", kind.table), monitor));
        }
    }
    for (minute, is_read, opened) in [(1, true, 1), (12, false, 0), (31, true, 0)] {
        let now = project.now + ChronoDuration::minutes(minute);
        if is_read {
            for kind in &KINDS {
                kind.read(&project, now - ChronoDuration::minutes(1))
                    .await?;
            }
        }
        for (watched, monitor) in &monitors {
            let judged = project.judge(*monitor, now).await?;
            assert_eq!(
                judged.incidents_opened.len(),
                opened,
                "{watched}, minute {minute}"
            );
            assert!(
                judged.incidents_resolved.is_empty(),
                "{watched}, minute {minute}"
            );
        }
    }
    Ok(())
}
