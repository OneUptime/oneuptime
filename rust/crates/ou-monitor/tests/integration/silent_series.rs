//! Grouped metric monitors whose series stop: silence of what sends them is not recovery, and a
//! resource that goes silent is told by its name.

use crate::anomalies::Project;
use crate::complete_monitoring::single_criteria_steps;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// Where the steps of a monitor with one step have its criteria.
pub(super) const CRITERIA: &str =
    "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray";

/// The state of Ceph's daemons, one series each, over the five minutes before a check.
fn slow_operations_by_daemon() -> (&'static str, Value) {
    let config = json!({
        "clusterIdentifier": "ceph-1",
        "rollingTime": "Past 5 Minutes",
        "metricViewConfig": {
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a" },
                "metricQueryData": {
                    "filterData": {
                        "metricName": "ceph_daemon_health_metrics",
                        "aggegationType": "Max",
                        "attributes": { "type": "SLOW_OPS" }
                    },
                    "groupByAttributeKeys": ["ceph_daemon"]
                }
            }],
            "formulaConfigs": []
        }
    });
    ("cephMonitor", config)
}

fn slow_operations(filter_type: &str, options: Value) -> Value {
    let mut condition = json!({
        "checkOn": "Metric Value",
        "filterType": filter_type,
        "value": 0,
        "metricMonitorOptions": { "metricAlias": "a", "metricAggregationType": "Any Value" }
    });
    if let (Some(own), Some(more)) = (
        condition["metricMonitorOptions"].as_object_mut(),
        options.as_object(),
    ) {
        own.extend(more.clone());
    }
    condition
}

/// Adds a criteria to a monitor of one step that brings it back to its default status by a
/// condition, and opens nothing.
pub(super) fn with_recovery(
    mut steps: Value,
    condition: Value,
) -> Result<Value, Box<dyn Error + Send + Sync>> {
    let online = steps["value"]["defaultMonitorStatusId"].clone();
    steps
        .pointer_mut(CRITERIA)
        .and_then(Value::as_array_mut)
        .ok_or("the criteria of the step")?
        .push(json!({ "_type": "MonitorCriteriaInstance", "value": {
            "id": "back",
            "name": "Back to normal",
            "filterCondition": "All",
            "filters": [condition],
            "changeMonitorStatus": true,
            "monitorStatusId": online,
        } }));
    Ok(steps)
}

/// The templates of storage and virtualization platforms bring a monitor back when a check is 0,
/// and count one that is gone as 0. With the agent stopped every series is gone too: that used to
/// resolve all incidents and turn the monitor green, in the middle of the outage.
#[tokio::test]
async fn an_agent_that_stops_brings_no_monitor_back() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let gauge = |name: &str, own: Value, value: f64, at| {
        let mut attributes = json!({ "resource.ceph.cluster.name": "ceph-1" });
        if let (Some(all), Some(own)) = (attributes.as_object_mut(), own.as_object()) {
            all.extend(own.clone());
        }
        let gauge = json!({
            "name": name, "metricPointType": "Gauge", "value": value, "attributes": attributes,
        });
        project.row(service, "time", at, gauge)
    };
    let slow = json!([slow_operations("Greater Than", json!({}))]);
    let steps = single_criteria_steps(
        "step",
        "slow",
        &project.seeded,
        slow,
        Some(slow_operations_by_daemon()),
    );
    let online = steps["value"]["defaultMonitorStatusId"].clone();
    let fast = slow_operations("Equal To", json!({ "onNoDataPolicy": "Treat As Zero" }));
    let steps = with_recovery(steps, fast)?;
    let monitor = project
        .monitor_with_steps(monitor_type::CEPH, steps)
        .await?;

    let reading = project.now - ChronoDuration::seconds(90);
    let osd = |name: &str, slow: f64| {
        let labels = json!({ "ceph_daemon": name, "type": "SLOW_OPS" });
        gauge("ceph_daemon_health_metrics", labels, slow, reading)
    };
    project
        .insert("MetricItemV3", &[osd("osd.3", 7.0), osd("osd.4", 0.0)])
        .await?;
    let slow = project.judge(monitor, project.now).await?;
    assert_eq!(slow.incidents_opened.len(), 1);
    assert!(slow.status_changed_to.is_some());

    // Nothing arrives any more, of the daemons or of the cluster.
    let silent = project.now + ChronoDuration::minutes(15);
    let judged = project.judge(monitor, silent).await?;
    assert_eq!(judged.incidents_resolved.len(), 0);
    assert_eq!(judged.status_changed_to, None);

    // The cluster reports, and no daemon has slow operations to report.
    let back = project.now + ChronoDuration::minutes(30);
    let answers = back - ChronoDuration::seconds(90);
    project
        .insert(
            "MetricItemV3",
            &[gauge("ceph_health_status", json!({}), 0.0, answers)],
        )
        .await?;
    let judged = project.judge(monitor, back).await?;
    assert_eq!(judged.incidents_resolved.len(), 1);
    assert_eq!(judged.status_changed_to.as_deref(), online.as_str());
    Ok(())
}

/// How a monitor of a type watches all resources of a kind.
pub(super) struct Fleet {
    pub(super) monitor_type: &'static str,
    config_key: &'static str,
    /// The table that lists the resources, and its columns with the name they send and with the
    /// time they last sent something.
    pub(super) listed_in: [&'static str; 3],
    /// The attribute with that name.
    pub(super) key: &'static str,
}

impl Fleet {
    pub(super) const fn new(
        monitor_type: &'static str,
        config_key: &'static str,
        listed_in: [&'static str; 3],
        key: &'static str,
    ) -> Self {
        Self {
            monitor_type,
            config_key,
            listed_in,
            key,
        }
    }

    /// The average of a metric for each of the resources, over the ten minutes before a check.
    pub(super) fn averages(
        &self,
        metric: &str,
        group_by: &[&str],
        attributes: Value,
    ) -> (&str, Value) {
        let config = json!({
            "rollingTime": "Past 10 Minutes",
            "metricViewConfig": {
                "queryConfigs": [{
                    "metricAliasData": { "metricVariable": "a" },
                    "metricQueryData": {
                        "filterData": {
                            "metricName": metric,
                            "aggegationType": "Avg",
                            "attributes": attributes
                        },
                        "groupByAttributeKeys": group_by
                    }
                }]
            }
        });
        (self.config_key, config)
    }
}

const SEEN: &str = "lastSeenAt";

pub(super) const FLEETS: [Fleet; 13] = [
    Fleet::new(
        monitor_type::HOST,
        "hostMonitor",
        ["Host", "hostIdentifier", SEEN],
        "resource.host.name",
    ),
    Fleet::new(
        monitor_type::METRICS,
        "metricMonitor",
        ["Host", "hostIdentifier", SEEN],
        "host.name",
    ),
    Fleet::new(
        monitor_type::METRICS,
        "metricMonitor",
        ["DatabaseServer", "_id", "collectorLastSeenAt"],
        "oneuptime.database.server.id",
    ),
    Fleet::new(
        monitor_type::KUBERNETES,
        "kubernetesMonitor",
        ["KubernetesCluster", "clusterIdentifier", SEEN],
        "resource.k8s.cluster.name",
    ),
    Fleet::new(
        monitor_type::DOCKER,
        "dockerMonitor",
        ["DockerHost", "hostIdentifier", SEEN],
        "oneuptime.docker.host.name",
    ),
    Fleet::new(
        monitor_type::PODMAN,
        "podmanMonitor",
        ["PodmanHost", "hostIdentifier", SEEN],
        "oneuptime.podman.host.name",
    ),
    Fleet::new(
        monitor_type::DOCKER_SWARM,
        "dockerSwarmMonitor",
        ["DockerSwarmCluster", "name", SEEN],
        "resource.docker.swarm.cluster.name",
    ),
    Fleet::new(
        monitor_type::PROXMOX,
        "proxmoxMonitor",
        ["ProxmoxCluster", "name", SEEN],
        "proxmox.cluster.name",
    ),
    Fleet::new(
        monitor_type::VMWARE,
        "vmwareMonitor",
        ["VMwareVCenter", "name", SEEN],
        "resource.vmware.vcenter.name",
    ),
    Fleet::new(
        monitor_type::XCP_NG,
        "xcpNgMonitor",
        ["XcpNgPool", "poolIdentifier", SEEN],
        "resource.xcp_ng.pool.id",
    ),
    Fleet::new(
        monitor_type::OPENSTACK,
        "openstackMonitor",
        ["OpenStackCloud", "name", SEEN],
        "resource.openstack.cloud.name",
    ),
    Fleet::new(
        monitor_type::CEPH,
        "cephMonitor",
        ["CephCluster", "name", SEEN],
        "resource.ceph.cluster.name",
    ),
    Fleet::new(
        monitor_type::STORAGE_ARRAY,
        "storageArrayMonitor",
        ["StorageArray", "name", SEEN],
        "resource.storage.array.name",
    ),
];

/// Lists a resource in its table, by the name it sends: since a time, and with the last time it
/// sent something.
pub(super) async fn list(
    project: &Project,
    [table, name_column, seen_column]: [&str; 3],
    name: &str,
    [listed_at, seen_at]: [DateTime<Utc>; 2],
    is_archived: bool,
) -> TestResult {
    let mut row = json!({
        "_id": Uuid::new_v4(),
        "createdAt": listed_at,
        "version": 1,
        "projectId": project.seeded.project_id,
        "name": name,
        "slug": format!("{name}-{}", Uuid::new_v4()),
        "isArchived": is_archived,
    });
    if table == "DatabaseServer" {
        row["databaseIdentifier"] = json!(name);
        row["dbSystem"] = json!("postgresql");
    }
    row[name_column] = json!(name);
    row[seen_column] = json!(seen_at);
    let columns: Vec<String> = row
        .as_object()
        .into_iter()
        .flat_map(|row| row.keys())
        .map(|column| format!(r#""{column}""#))
        .collect();
    let columns = columns.join(", ");
    let sql = format!(
        r#"INSERT INTO "{table}" ({columns})
           SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&row)
        .execute(&project.pool)
        .await?;
    Ok(())
}

/// "Has No Data", as the Stopped Reporting templates ask.
fn no_data() -> Value {
    json!({
        "checkOn": "Metric Value",
        "filterType": "Is Empty",
        "metricMonitorOptions": { "metricAlias": "a" }
    })
}

/// Of five resources one still reports, one stopped two hours ago, one was switched off days ago
/// and one is archived. The last one is new since the window of the check ended. The second one
/// alone is missed, and its incident names it. The one that was switched off used to alert for
/// ever, and a database that went silent never did.
#[tokio::test]
async fn a_resource_that_stops_has_an_incident_that_names_it() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let reading = project.now - ChronoDuration::seconds(90);
    let [reports, stopped, switched_off, archived, new] = ["a", "b", "c", "d", "e"]
        .map(|name| format!("{name}0000000-0000-4000-8000-00000000000{name}"));
    let long_ago = project.now - ChronoDuration::days(30);
    let hours_ago = |hours| project.now - ChronoDuration::hours(hours);
    let since = project.now + ChronoDuration::seconds(5);
    for (place, fleet) in FLEETS.iter().enumerate() {
        for (name, times, is_archived) in [
            (&reports, [long_ago, project.now], false),
            (&stopped, [long_ago, hours_ago(2)], false),
            (&switched_off, [long_ago, hours_ago(72)], false),
            (&archived, [long_ago, hours_ago(2)], true),
            (&new, [since, since], false),
        ] {
            list(&project, fleet.listed_in, name, times, is_archived).await?;
        }
        let metric = format!("reports.{place}");
        // A host is the same one however its name is written.
        let sent_as = if fleet.listed_in[1] == "hostIdentifier" {
            reports.to_uppercase()
        } else {
            reports.clone()
        };
        let gauge = json!({
            "name": metric,
            "metricPointType": "Gauge",
            "value": 10.0,
            "attributes": {
                fleet.key: sent_as,
                "region": "eu",
                "resource.container.runtime": fleet.monitor_type.to_lowercase(),
            },
        });
        let rows = [project.row(service, "time", reading, gauge)];
        project.insert("MetricItemV3", &rows).await?;

        let by_name = [fleet.key];
        let all = |metric: &str| fleet.averages(metric, &by_name, json!({}));
        let is_low = |policy: Value| {
            json!({
                "checkOn": "Metric Value",
                "filterType": "Less Than",
                "value": 5,
                "metricMonitorOptions": {
                    "metricAlias": "a",
                    "metricAggregationType": "Any Value",
                    "onNoDataPolicy": policy
                }
            })
        };
        let of_a_region = json!({ "region": "eu" });
        let nobody: &[&String] = &[];
        // The record of many series has no labels of one.
        let one_for_all = "-".to_string();
        for (config, condition, silent, case) in [
            (all(&metric), no_data(), &[&stopped][..], "has no data"),
            (
                all(&metric),
                is_low(json!("Treat As Zero")),
                &[&stopped],
                "none is 0",
            ),
            (all(&metric), is_low(Value::Null), nobody, "nobody asked"),
            (
                fleet.averages(&metric, &[fleet.key, "region"], json!({})),
                no_data(),
                nobody,
                "by region too",
            ),
            (
                fleet.averages(&metric, &by_name, of_a_region),
                no_data(),
                nobody,
                "only those of a region: who is in it is not known",
            ),
            // Nothing at all arrives, and there is nothing to judge.
            (
                all("sent.by.nobody"),
                no_data(),
                &[&one_for_all],
                "all are silent",
            ),
        ] {
            let monitor = project
                .monitor(fleet.monitor_type, config, condition)
                .await?;
            let judged = project.judge(monitor, project.now).await?;
            let names: Vec<String> = sqlx::query_scalar(
                r#"SELECT COALESCE("seriesLabels" ->> $2, '-') AS name
                   FROM "Incident" WHERE "_id" = ANY($1) ORDER BY name"#,
            )
            .bind(&judged.incidents_opened)
            .bind(fleet.key)
            .fetch_all(&project.pool)
            .await?;
            let expected: Vec<&String> = silent.to_vec();
            let names: Vec<&String> = names.iter().collect();
            assert_eq!(
                names, expected,
                "{} by {}: {case}",
                fleet.monitor_type, fleet.key
            );
        }
        let table = fleet.listed_in[0];
        sqlx::query(sqlx::AssertSqlSafe(format!(r#"DELETE FROM "{table}""#)))
            .execute(&project.pool)
            .await?;
    }
    Ok(())
}

/// A network that is down takes all of its hosts with it, and a server that was away for longer
/// than the window finds nothing in it. Each host had an incident then, and each a page.
#[tokio::test]
async fn a_fleet_that_goes_silent_as_a_whole_has_one_incident() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let hosts = &FLEETS[0];
    let names: Vec<String> = (1..=60).map(|number| format!("web-{number}")).collect();
    let times = [project.now - ChronoDuration::days(30), project.now];
    for name in &names {
        list(&project, hosts.listed_in, name, times, false).await?;
    }
    let report = |names: &[String], check: DateTime<Utc>| -> Vec<Value> {
        let of_host = |name: &String| {
            let gauge = json!({
                "name": "cpu",
                "metricPointType": "Gauge",
                "value": 7.0,
                "attributes": { hosts.key: name },
            });
            project.row(service, "time", check - ChronoDuration::seconds(90), gauge)
        };
        names.iter().map(of_host).collect()
    };
    let nothing = Vec::<Uuid>::new();
    let config = hosts.averages("cpu", &[hosts.key], json!({}));
    let monitor = project
        .monitor(hosts.monitor_type, config, no_data())
        .await?;

    // One that stops while the others go on has an incident of its own.
    let rows = report(&names[1..], project.now);
    project.insert("MetricItemV3", &rows).await?;
    let first = project.judge(monitor, project.now).await?.incidents_opened;
    assert_eq!(first.len(), 1);

    // Then the others stop too, all at once.
    let dark = project.now + ChronoDuration::minutes(20);
    let judged = project.judge(monitor, dark).await?;
    let of_all = judged.incidents_opened;
    assert_eq!(
        (of_all.len(), judged.incidents_resolved),
        (1, nothing.clone())
    );
    let (title, description, stands_for): (String, String, i32) = sqlx::query_as(
        r#"SELECT "title", "description", jsonb_array_length("rolledUpSeriesFingerprints")
           FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(of_all[0])
    .fetch_one(&project.pool)
    .await?;
    assert_eq!(title, "Monitor down - 59 series");
    assert!(description.contains("web-60"), "{description}");
    assert_eq!(stands_for, 59);

    // It is told once, and stays until the last of them is back.
    let minutes_later = |minutes| dark + ChronoDuration::minutes(minutes);
    let still_dark = project.judge(monitor, minutes_later(1)).await?;
    assert_eq!(still_dark.incidents_opened, nothing);
    let most = report(&names[..59], minutes_later(20));
    project.insert("MetricItemV3", &most).await?;
    let most_are_back = project.judge(monitor, minutes_later(20)).await?;
    assert_eq!(most_are_back.incidents_opened, nothing);
    assert_eq!(most_are_back.incidents_resolved, first);
    let all = report(&names, minutes_later(40));
    project.insert("MetricItemV3", &all).await?;
    let all_are_back = project.judge(monitor, minutes_later(40)).await?;
    assert_eq!(all_are_back.incidents_resolved, of_all);
    Ok(())
}

/// A device of an IoT fleet is expected because it was registered, however long it has been
/// silent, until its credential is turned off. One that was registered since the window of the
/// check ended was not expected in it.
#[tokio::test]
async fn a_registered_device_is_missed_until_its_credential_is_off() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let fleet_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IoTFleet" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Building A', $3)"#,
    )
    .bind(fleet_id)
    .bind(project.seeded.project_id)
    .bind(fleet_id.to_string())
    .execute(&project.pool)
    .await?;
    let long_ago = project.now - ChronoDuration::days(30);
    let since = project.now + ChronoDuration::seconds(5);
    for (device, is_enabled, registered_at) in [
        ("Door-1", true, long_ago),
        ("Door-2", true, long_ago),
        ("Door-3", false, long_ago),
        ("Door-4", true, since),
    ] {
        sqlx::query(
            r#"INSERT INTO "IoTDeviceCredential" (
                   "_id", "version", "projectId", "iotFleetId", "name", "externalId",
                   "isEnabled", "secretKey", "createdAt"
               ) VALUES ($1, 1, $2, $3, $4, $4, $5, 'unused', $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project.seeded.project_id)
        .bind(fleet_id)
        .bind(device)
        .bind(is_enabled)
        .bind(registered_at)
        .execute(&project.pool)
        .await?;
    }
    let up = json!({
        "name": "iot_device_up",
        "metricPointType": "Gauge",
        "value": 1.0,
        "attributes": { "resource.iot.fleet.name": "Building A", "device.id": "Door-1" },
    });
    let reading = project.now - ChronoDuration::seconds(90);
    let rows = [project.row(service, "time", reading, up)];
    project.insert("MetricItemV3", &rows).await?;

    let fleet = Fleet::new(
        monitor_type::IOT_DEVICE,
        "iotMonitor",
        ["", "", ""],
        "device.id",
    );
    let offline = json!({
        "checkOn": "Metric Value",
        "filterType": "Less Than",
        "value": 1,
        "metricMonitorOptions": { "metricAlias": "a", "onNoDataPolicy": "Treat As Zero" }
    });
    for (own, silent) in [
        (json!({ "fleetIdentifier": "building a" }), &["Door-2"][..]),
        // Door-1 is the only one asked about.
        (
            json!({ "fleetIdentifier": "Building A", "resourceFilters": { "deviceId": "Door-1" } }),
            &[],
        ),
    ] {
        let (config_key, mut config) = fleet.averages("iot_device_up", &["device.id"], json!({}));
        if let (Some(config), Some(own)) = (config.as_object_mut(), own.as_object()) {
            config.extend(own.clone());
        }
        let monitor = project
            .monitor(fleet.monitor_type, (config_key, config), offline.clone())
            .await?;
        let judged = project.judge(monitor, project.now).await?;
        let names: Vec<String> = sqlx::query_scalar(
            r#"SELECT "seriesLabels" ->> 'device.id' FROM "Incident" WHERE "_id" = ANY($1)"#,
        )
        .bind(&judged.incidents_opened)
        .fetch_all(&project.pool)
        .await?;
        assert_eq!(names, silent, "{own}");
    }
    Ok(())
}

/// A monitor expects 10,000 hosts or devices to report at most. Its log says so when there are
/// more, and nobody would hear of one of those that stops (#20120).
#[tokio::test]
async fn the_log_says_when_there_are_more_resources_than_are_expected() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let (project_id, fleet_id) = (project.seeded.project_id, Uuid::new_v4());
    let long_ago = project.now - ChronoDuration::days(30);
    for listed in [
        r#"INSERT INTO "Host" ("_id", "version", "createdAt", "projectId", "name", "slug",
                               "hostIdentifier", "lastSeenAt")
           SELECT gen_random_uuid(), 1, $3, $1, 'web-' || n, $2::text || n, 'web-' || n, NOW()
           FROM generate_series(1, 10001) n"#,
        r#"INSERT INTO "IoTFleet" ("_id", "version", "createdAt", "projectId", "name", "slug")
           VALUES ($2, 1, $3, $1, 'Building A', $2::text)"#,
        r#"INSERT INTO "IoTDeviceCredential" ("_id", "version", "createdAt", "projectId",
                                              "iotFleetId", "name", "externalId", "isEnabled",
                                              "secretKey")
           SELECT gen_random_uuid(), 1, $3, $1, $2, 'web-' || n, 'web-' || n, TRUE, 'unused'
           FROM generate_series(1, 10001) n"#,
    ] {
        sqlx::query(listed)
            .bind(project_id)
            .bind(fleet_id)
            .bind(long_ago)
            .execute(&project.pool)
            .await?;
    }
    let devices = Fleet::new(
        monitor_type::IOT_DEVICE,
        "iotMonitor",
        ["", "", ""],
        "device.id",
    );
    let limit = "A monitor expects at most 10000 resources to report: the first ones by name. \
                 There are more here, so one of the others can stop reporting without an incident \
                 or alert.";
    for (fleet, one_fewer) in [
        (
            &FLEETS[0],
            r#"UPDATE "Host" SET "isArchived" = TRUE WHERE "name" = 'web-7'"#,
        ),
        (
            &devices,
            r#"UPDATE "IoTDeviceCredential" SET "isEnabled" = FALSE WHERE "name" = 'web-7'"#,
        ),
    ] {
        let (config_key, mut config) = fleet.averages("load", &[fleet.key], json!({}));
        config["fleetIdentifier"] = json!("Building A");
        let busy = json!({
            "checkOn": "Metric Value",
            "filterType": "Greater Than",
            "value": 5,
            "metricMonitorOptions": { "metricAlias": "a", "onNoDataPolicy": "Treat As Zero" }
        });
        let monitor = project
            .monitor(fleet.monitor_type, (config_key, config), busy)
            .await?;
        for (minutes, said) in [(0, vec![json!(limit)]), (1, vec![])] {
            let at = project.now + ChronoDuration::minutes(minutes);
            project.judge(monitor, at).await?;
            let events = project.events_of_check(monitor, at).await?.into_iter();
            let left_out = events.filter(|event| event["type"] == "series-left-out");
            let words: Vec<Value> = left_out.map(|event| event["message"].clone()).collect();
            assert_eq!(words, said, "{}", fleet.monitor_type);
            sqlx::query(one_fewer).execute(&project.pool).await?;
        }
    }
    Ok(())
}

/// A monitor of all hosts that brings itself back when a value is low, and counts one that is
/// missing as 0: the only host going down must not resolve what it was in the middle of.
#[tokio::test]
async fn the_silence_of_every_host_is_no_recovery() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let hosts = &FLEETS[0];
    let times = [project.now - ChronoDuration::days(30), project.now];
    list(&project, hosts.listed_in, "web-1", times, false).await?;
    let gauge = json!({
        "name": "cpu",
        "metricPointType": "Gauge",
        "value": 97.0,
        "attributes": { hosts.key: "web-1" },
    });
    let reading = project.now - ChronoDuration::seconds(90);
    let rows = [project.row(service, "time", reading, gauge)];
    project.insert("MetricItemV3", &rows).await?;

    let cpu = |filter_type: &str, policy: Value| {
        json!({
            "checkOn": "Metric Value",
            "filterType": filter_type,
            "value": 90,
            "metricMonitorOptions": {
                "metricAlias": "a",
                "metricAggregationType": "Any Value",
                "onNoDataPolicy": policy
            }
        })
    };
    let high = json!([cpu("Greater Than", Value::Null)]);
    let config = hosts.averages("cpu", &[hosts.key], json!({}));
    let steps = single_criteria_steps("step", "high", &project.seeded, high, Some(config));
    let steps = with_recovery(steps, cpu("Less Than", json!("Treat As Zero")))?;
    let monitor = project
        .monitor_with_steps(hosts.monitor_type, steps)
        .await?;
    let judged = project.judge(monitor, project.now).await?;
    assert_eq!(judged.incidents_opened.len(), 1);
    assert!(judged.status_changed_to.is_some());

    let silent = project.now + ChronoDuration::minutes(30);
    let judged = project.judge(monitor, silent).await?;
    assert_eq!(judged.incidents_resolved, Vec::<Uuid>::new());
    assert_eq!(judged.status_changed_to, None);

    // Nobody knows which hosts to miss while the list of them cannot be read.
    sqlx::query(r#"ALTER TABLE "Host" RENAME TO "Away""#)
        .execute(&project.pool)
        .await?;
    assert!(project.judge(monitor, silent).await.is_err());
    Ok(())
}
