//! The logs of SNMP traps: where the other logs of the device that sent them are, for as long
//! (#17355), and read by the project's drop filters, scrub rules and pipelines as they are
//! (#18720).

use crate::anomalies::Project;
use crate::complete_monitoring::{seed_monitor, single_criteria_steps};
use crate::snmp_traps::{history_in, TestError, TestResult};
use chrono::Duration as ChronoDuration;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::snmp_trap_routing::{
    file_snmp_trap, lookup_device_tiers_by_probe_and_source, FiledSnmpTrap,
};
use ou_telemetry::correlation::{entity_key, EntityType};
use ou_telemetry::drop_filter_drops::{self, DropFilterDropRecorder, PgDropCountWriter};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

const BATTERY_LOW: &str = "1.3.6.1.4.1.318.0.5";
const SELF_TEST_PASSED: &str = "1.3.6.1.4.1.318.0.7";

struct Network {
    project: Project,
    probe: Uuid,
}

impl Network {
    async fn open() -> Result<Option<Self>, TestError> {
        let Some(project) = Project::open().await? else {
            return Ok(None);
        };
        let probe = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key",
                                    "probeVersion")
               VALUES ($1, 1, $2, 'Plant room', 'plant-room', 'plant-room-key', '18.8.0')"#,
        )
        .bind(probe)
        .bind(project.seeded.project_id)
        .execute(&project.pool)
        .await?;
        Ok(Some(Self { project, probe }))
    }

    async fn device(&self, name: &str, address: &str) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("version", "projectId", "name", "slug", "hostname",
                                            "probeId", "isPollingEnabled")
               VALUES (1, $1, $2, $3, $3, $4, true)"#,
        )
        .bind(self.project.seeded.project_id)
        .bind(name)
        .bind(address)
        .bind(self.probe)
        .execute(&self.project.pool)
        .await?;
        Ok(())
    }

    /// Runs statements that set how long telemetry is kept.
    async fn set(&self, statement: &'static str) -> TestResult {
        sqlx::query(statement).execute(&self.project.pool).await?;
        Ok(())
    }

    /// The log of a trap from `address`, as a server files it that was started just now.
    async fn log_of_a_trap_from(&self, address: &str) -> Result<Value, TestError> {
        self.log_of(address, json!({ "snmpVersion": "2c" })).await
    }

    /// Files `trap`, which came from `address`, as a server does that was started just now.
    async fn file(&self, address: &str, mut trap: Value) -> Result<FiledSnmpTrap, TestError> {
        let pool = &self.project.pool;
        let history = history_in(pool, &self.project.clickhouse);
        let received_at = self.project.now - ChronoDuration::seconds(90);
        trap["sourceIpAddress"] = json!(address);
        trap["receivedAt"] = json!(received_at.to_rfc3339());
        let senders = lookup_device_tiers_by_probe_and_source(pool, self.probe, address).await?;
        Ok(file_snmp_trap(pool, Some(&history), self.probe, &senders, &trap).await?)
    }

    /// The log of `trap`, one that says what it says and comes from `address`.
    async fn log_of(&self, address: &str, mut trap: Value) -> Result<Value, TestError> {
        trap["trapOid"] = json!(BATTERY_LOW);
        trap["varbinds"] = json!([]);
        let filed = self.file(address, trap).await?;
        assert_eq!(filed.log_rows_written, 1);
        let clickhouse = &self.project.clickhouse;
        let query = format!(
            "SELECT toString(primaryEntityId) AS service, primaryEntityType AS type, severityText,
                    entityKeys, serviceEntityKey, attributes, attributeKeys,
                    toInt32(dateDiff('day', createdAt, retentionDate)) AS days
             FROM LogItemV3 WHERE attributes['snmpTrap.sourceIp'] = '{address}'
             ORDER BY _id DESC LIMIT 1"
        );
        let logs: Vec<Value> = clickhouse.query_json_rows(&query).await?;
        Ok(logs.into_iter().next().ok_or("no log")?)
    }

    /// The project's service of a name.
    async fn service(&self, name: &str) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(r#"SELECT "_id" FROM "Service" WHERE "telemetryServiceName" = $1"#)
            .bind(name)
            .fetch_one(&self.project.pool)
            .await
    }
}

#[tokio::test]
async fn a_trap_is_a_log_of_the_service_named_as_its_device() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    network.device(" router-1 ", "10.80.0.1").await?;
    // The device sent logs before: it is a service already.
    let of_router = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug",
                                  "telemetryServiceName", "serviceColor")
           VALUES ($1, 1, $2, 'Router in the cellar', 'router', 'Router-1', '#6366f1')"#,
    )
    .bind(of_router)
    .bind(network.project.seeded.project_id)
    .execute(&network.project.pool)
    .await?;
    network.device("switch-1", "10.80.0.2").await?;

    let from_router = network.log_of_a_trap_from("10.80.0.1").await?;
    let from_switch = network.log_of_a_trap_from("10.80.0.2").await?;
    let from_nobody = network.log_of_a_trap_from("10.80.0.3").await?;
    let of_switch = network.service("switch-1").await?;
    let of_nobody = network.service("network-devices").await?;
    for (log, service, name) in [
        (&from_router, of_router, "router-1"),
        (&from_switch, of_switch, "switch-1"),
        (&from_nobody, of_nobody, "network-devices"),
    ] {
        let project = network.project.seeded.project_id.to_string();
        let names = BTreeMap::from([("service.name".to_string(), name.to_string())]);
        let key = entity_key(&project, EntityType::Service, &names);
        assert_eq!(log["service"], json!(service), "{name}");
        assert_eq!(log["type"], "OpenTelemetry", "{name}");
        assert_eq!(log["severityText"], "Information", "{name}");
        assert_eq!(log["entityKeys"], json!([key]), "{name}");
        assert_eq!(log["serviceEntityKey"], json!(key), "{name}");
        assert_eq!(log["attributes"]["oneuptime.service.id"], json!(service));
        assert_eq!(log["attributes"]["oneuptime.service.name"], json!(name));
        let keys: Vec<String> = serde_json::from_value(log["attributeKeys"].clone())?;
        assert!(
            keys.contains(&"oneuptime.service.name".to_string()),
            "{name}"
        );
    }

    // A Logs monitor of the device's service, or of a severity, sees the trap.
    let any = json!({ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 });
    for (filter, value, incidents) in [
        ("telemetryServiceIds", json!([of_switch]), 1),
        ("severityTexts", json!(["Information"]), 1),
        ("severityTexts", json!(["Error"]), 0),
    ] {
        let mut logs = json!({
            "lastXSecondsOfLogs": 300, "attributes": { "snmpTrap.oid": BATTERY_LOW },
        });
        logs[filter] = value.clone();
        let step = ("logMonitor", logs);
        let project = &network.project;
        let opened = project
            .incidents_of(monitor_type::LOGS, step, any.clone())
            .await?;
        assert_eq!(opened, incidents, "{filter} {value}");
    }
    Ok(())
}

#[tokio::test]
async fn a_traps_log_is_kept_as_long_as_the_project_keeps_its_logs() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    network.device("router-1", "10.81.0.1").await?;
    for (setting, days) in [
        (
            r#"UPDATE "Project" SET "defaultTelemetryRetentionInDays" = 90"#,
            90,
        ),
        (
            r#"UPDATE "Project" SET "defaultTelemetryRetentionInDays" = 3"#,
            3,
        ),
        (
            r#"UPDATE "Project" SET "telemetryRetentionConfig" = '{ "logs": { "default": 60 } }'"#,
            60,
        ),
        (
            r#"UPDATE "Project" SET "telemetryRetentionConfig" =
                   '{ "logs": { "default": 60, "bySeverity": { "Information": 45, "Error": 80 } } }'"#,
            45,
        ),
        (
            r#"UPDATE "Service" SET "retainTelemetryDataForDays" = 50"#,
            50,
        ),
        // The installation's limit, and what a project may have instead of it.
        (
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "maxTelemetryRetentionInDays")
               VALUES ('00000000-0000-0000-0000-000000000000', 1, 30)
               ON CONFLICT ("_id") DO UPDATE SET "maxTelemetryRetentionInDays" = 30"#,
            30,
        ),
        (
            r#"UPDATE "Project" SET "maxTelemetryRetentionInDays" = 40"#,
            40,
        ),
        (
            r#"UPDATE "Project" SET "maxTelemetryRetentionInDays" = 0"#,
            50,
        ),
    ] {
        network.set(setting).await?;
        let log = network.log_of_a_trap_from("10.81.0.1").await?;
        assert_eq!(log["days"], json!(days), "{setting}");
    }
    Ok(())
}

/// The event of a switch that is not added yet offers to add it, at the site whose login it uses.
#[tokio::test]
async fn the_trap_of_a_switch_to_be_added_names_the_site_whose_login_signed_it() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let project = network.project.seeded.project_id;
    let site: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkSite" ("version", "projectId", "probeId", "name", "slug")
           VALUES (1, $1, $2, 'Berlin', 'berlin') RETURNING "_id""#,
    )
    .bind(project)
    .bind(network.probe)
    .fetch_one(&network.project.pool)
    .await?;
    let trap = json!({
        "snmpVersion": "3", "securityLevel": "authPriv", "securityName": "berlin-traps",
        "signedBy": { "projectIds": [project], "siteIds": [site] },
    });
    let log = network.log_of("10.82.0.1", trap).await?;
    assert_eq!(log["attributes"]["snmpTrap.unmatched"], "true");
    assert_eq!(log["attributes"]["networkSite.id"], json!(site));
    let keys: Vec<String> = serde_json::from_value(log["attributeKeys"].clone())?;
    assert!(keys.contains(&"networkSite.id".to_string()), "{keys:?}");
    Ok(())
}

/// A trap's log is dropped, hidden and changed by what the project set up for its logs, as the
/// syslog of the same device is; and its monitors judge the trap whatever becomes of the log.
#[tokio::test]
async fn the_log_of_a_trap_passes_the_projects_drop_filters_scrub_rules_and_pipelines() -> TestResult
{
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let project = &network.project;
    let (pool, id) = (&project.pool, project.seeded.project_id);
    network.device("ups-1", "203.0.113.5").await?;
    let device: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "NetworkDevice""#)
        .fetch_one(pool)
        .await?;
    let of_device = ("networkDeviceMonitor", json!({ "networkDeviceId": device }));
    let steps = single_criteria_steps("step", "met", &project.seeded, json!([]), Some(of_device));
    let kind = monitor_type::NETWORK_DEVICE;
    seed_monitor(
        pool,
        &project.store,
        &project.seeded,
        kind,
        steps,
        None,
        true,
    )
    .await?;

    // No log of a self-test, no address in any log, and a battery that runs low is an event of the
    // project's own, an error, which it keeps for longer.
    let filter: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "LogDropFilter" ("version", "projectId", "name", "filterQuery", "action",
                                        "sortOrder", "isEnabled")
           VALUES (1, $1, 'Self-tests', $2, 'drop', 1, TRUE) RETURNING "_id""#,
    )
    .bind(id)
    .bind(format!("attributes.snmpTrap.oid = '{SELF_TEST_PASSED}'"))
    .fetch_one(pool)
    .await?;
    let rule: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "LogScrubRule" ("version", "projectId", "name", "patternType",
                                       "scrubAction", "fieldsToScrub", "sortOrder", "isEnabled")
           VALUES (1, $1, 'Addresses', 'ipAddress', 'redact', 'both', 1, TRUE) RETURNING "_id""#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    let low = format!("attributes.snmpTrap.oid = '{BATTERY_LOW}'");
    let pipeline: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "LogPipeline" ("version", "projectId", "name", "filterQuery", "sortOrder",
                                      "isEnabled")
           VALUES (1, $1, 'Batteries', $2, 1, TRUE) RETURNING "_id""#,
    )
    .bind(id)
    .bind(&low)
    .fetch_one(pool)
    .await?;
    for (order, processor, configuration) in [
        (
            1,
            "CategoryProcessor",
            json!({
                "targetKey": "event.name",
                "categories": [{ "name": "ups.battery_low", "filterQuery": low }],
            }),
        ),
        (
            2,
            "SeverityRemapper",
            json!({
                "sourceKey": "event.name",
                "mappings": [{ "matchValue": "ups.battery_low", "severityText": "error" }],
            }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "LogPipelineProcessor" ("version", "projectId", "logPipelineId", "name",
                                                   "processorType", "configuration", "sortOrder",
                                                   "isEnabled")
               VALUES (1, $1, $2, $3, $3, $4, $5, TRUE)"#,
        )
        .bind(id)
        .bind(pipeline)
        .bind(processor)
        .bind(configuration)
        .bind(order)
        .execute(pool)
        .await?;
    }
    network
        .set(
            r#"UPDATE "Project" SET "telemetryRetentionConfig" =
                   '{ "logs": { "default": 60, "bySeverity": { "Error": 80 } } }'"#,
        )
        .await?;
    let drops = DropFilterDropRecorder::new(Arc::new(PgDropCountWriter::new(pool.clone())));
    drop_filter_drops::install(Some(Arc::clone(&drops)));

    let trap = |oid: &str| {
        json!({
            "snmpVersion": "2c",
            "trapOid": oid,
            "varbinds": [{ "oid": "1.3.6.1.4.1.318.2.3.3.0", "value": "ada from 198.51.100.7" }],
        })
    };
    // The filter discards it and counts it, and its monitor judges it.
    let dropped = network.file("203.0.113.5", trap(SELF_TEST_PASSED)).await?;
    assert_eq!(
        (dropped.log_rows_written, dropped.evaluations.len()),
        (0, 1)
    );
    drops.flush_all().await;
    let counted: i64 = sqlx::query_scalar(
        r#"SELECT "droppedCount"::bigint FROM "LogDropFilter" WHERE "_id" = $1"#,
    )
    .bind(filter)
    .fetch_one(pool)
    .await?;
    assert_eq!(counted, 1);

    // From the device, and from one that is not added yet and so is named by its address.
    for (address, name) in [("203.0.113.5", "ups-1"), ("203.0.113.9", "[REDACTED]")] {
        let filed = network.file(address, trap(BATTERY_LOW)).await?;
        assert_eq!(filed.log_rows_written, 1, "{address}");
        let newest = "SELECT body, severityText, attributes,
                             toInt32(dateDiff('day', createdAt, retentionDate)) AS days
                      FROM LogItemV3 ORDER BY _id DESC LIMIT 1";
        let logs: Vec<Value> = project.clickhouse.query_json_rows(newest).await?;
        let log = logs.into_iter().next().ok_or("no log")?;
        for (attribute, value) in [
            ("snmpTrap.oid", BATTERY_LOW),
            ("snmpTrap.sourceIp", "[REDACTED]"),
            ("event.name", "ups.battery_low"),
            ("event.domain", "network"),
            ("event.device", name),
        ] {
            assert_eq!(log["attributes"][attribute], value, "{attribute} of {log}");
        }
        assert_eq!(log["severityText"], "Error", "{log}");
        assert_eq!(log["days"], 80, "{log}");
        let text = log.to_string();
        assert!(text.contains("ada from [REDACTED]"), "{text}");
        assert!(
            !text.contains(address) && !text.contains("198.51.100.7"),
            "{text}"
        );
    }
    // Two traps are kept: one log each, and what the rule hid is counted.
    let stored = format!(
        "SELECT toInt32((SELECT count() FROM LogItemV3)) AS logs,
                toInt32((SELECT sum(valueCount) FROM ScrubRuleValueCountV1
                         WHERE scrubRuleId = '{rule}')) > 0 AS isCounted"
    );
    let stored: Vec<Value> = project.clickhouse.query_json_rows(&stored).await?;
    assert_eq!(stored, [json!({ "logs": 2, "isCounted": 1 })]);

    // While the project's rules cannot be read its traps are not kept, and are judged.
    network
        .set(r#"ALTER TABLE "LogScrubRule" RENAME COLUMN "patternType" TO "formerType""#)
        .await?;
    let filed = network.file("203.0.113.5", trap(BATTERY_LOW)).await?;
    assert_eq!((filed.log_rows_written, filed.evaluations.len()), (0, 1));
    Ok(())
}
