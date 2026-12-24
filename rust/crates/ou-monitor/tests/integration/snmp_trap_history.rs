//! The logs of SNMP traps: where the other logs of the device that sent them are, and for as long
//! (#17355).

use crate::anomalies::Project;
use crate::snmp_traps::{history_in, TestError, TestResult};
use chrono::Duration as ChronoDuration;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::snmp_trap_routing::{file_snmp_trap, lookup_device_tiers_by_probe_and_source};
use ou_telemetry::correlation::{entity_key, EntityType};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

const BATTERY_LOW: &str = "1.3.6.1.4.1.318.0.5";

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

    /// The log of `trap`, one that says what it says and comes from `address`.
    async fn log_of(&self, address: &str, mut trap: Value) -> Result<Value, TestError> {
        let (pool, clickhouse) = (&self.project.pool, &self.project.clickhouse);
        let history = history_in(pool, clickhouse);
        let received_at = self.project.now - ChronoDuration::seconds(90);
        trap["sourceIpAddress"] = json!(address);
        trap["trapOid"] = json!(BATTERY_LOW);
        trap["receivedAt"] = json!(received_at.to_rfc3339());
        trap["varbinds"] = json!([]);
        let senders = lookup_device_tiers_by_probe_and_source(pool, self.probe, address).await?;
        let filed = file_snmp_trap(pool, Some(&history), self.probe, &senders, &trap).await?;
        assert_eq!(filed.log_rows_written, 1);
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
