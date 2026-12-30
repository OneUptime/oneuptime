//! SNMP traps at a whole server (#17355): each is judged, and kept as a log of the device that
//! sent it where the server keeps telemetry; and those an earlier build kept as logs of no
//! service become such logs.

use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use ou_app::data_migration_domain::AppDomainDataMigrationRunner;
use ou_app::workers;
use ou_db_ch::testing::{fresh_clickhouse, fresh_clickhouse_tables};
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_jobs::PgJobQueue;
use ou_monitor::snmp_trap_queue::{
    traps_by_sender, MAX_WAITING_TRAPS_PER_SENDER, SNMP_TRAP_LISTS_QUEUE,
};
use ou_setup::migrations_17x::DomainDataMigrationRunner;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{composition, queue_without_a_clock, Services, TestResult, LIMIT};

const LINK_DOWN: &str = "1.3.6.1.6.3.1.1.5.3";

/// A probe, and a monitor that goes offline when the probe's switch says that a port is down.
struct WatchedSwitch {
    probe: Uuid,
    monitor: Uuid,
    offline: Uuid,
}

impl WatchedSwitch {
    async fn new(pool: &PgPool) -> TestResult<Self> {
        let [project, operational, offline, probe, switch, monitor] =
            [(); 6].map(|()| Uuid::new_v4());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ('{project}', 1, 'Office', 'office');
               INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
                   "priority", "isOperationalState", "isOfflineState")
               VALUES ('{operational}', 1, '{project}', 'Operational', 'operational', '#22c55e', 1, TRUE, FALSE),
                      ('{offline}', 1, '{project}', 'Offline', 'offline', '#ef4444', 2, FALSE, TRUE);
               INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion")
               VALUES ('{probe}', 1, '{project}', 'Cellar', 'cellar', 'cellar-key', '18.8.0');
               INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname",
                   "probeId", "isPollingEnabled")
               VALUES ('{switch}', 1, '{project}', 'switch-1', 'switch-1', '10.90.0.1', '{probe}', TRUE)"#
        )))
        .execute(pool)
        .await?;
        let criteria = json!({
            "id": "down",
            "name": "Port is down",
            "filterCondition": "All",
            "filters": [{
                "checkOn": "SNMP Trap Received (Trap OID)", "filterType": "Equal To", "value": LINK_DOWN,
            }],
            "changeMonitorStatus": true,
            "monitorStatusId": offline,
        });
        let step = json!({
            "id": "step",
            "networkDeviceMonitor": { "networkDeviceId": switch },
            "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": { "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance", "value": criteria,
                }] },
            },
        });
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                   "currentMonitorStatusId", "monitorSteps")
               VALUES ($1, 1, $2, 'Ports', 'ports', 'Network Device', $3, $4)"#,
        )
        .bind(monitor)
        .bind(project)
        .bind(operational)
        .bind(json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": operational,
                "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }],
            },
        }))
        .execute(pool)
        .await?;
        Ok(Self {
            probe,
            monitor,
            offline,
        })
    }

    /// Queues the trap as the server does that takes it from the probe, and waits for the monitor.
    async fn says_that_a_port_is_down(&self, pool: &PgPool) -> TestResult {
        let trap = json!({
            "sourceIpAddress": "10.90.0.1", "trapOid": LINK_DOWN, "snmpVersion": "2c",
            "receivedAt": Utc::now().to_rfc3339(),
            "varbinds": [{ "oid": "1.3.6.1.2.1.2.2.1.1.3", "value": "3" }],
        });
        let lists = traps_by_sender(&self.probe.to_string(), [&trap]);
        PgJobQueue::new(pool.clone())
            .push_to_lists(SNMP_TRAP_LISTS_QUEUE, &lists, MAX_WAITING_TRAPS_PER_SENDER)
            .await?;
        let until = tokio::time::Instant::now() + LIMIT;
        loop {
            let status: Uuid = sqlx::query_scalar(
                r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1"#,
            )
            .bind(self.monitor)
            .fetch_one(pool)
            .await?;
            if status == self.offline {
                return Ok(());
            }
            if tokio::time::Instant::now() > until {
                return Err("the trap was not judged".into());
            }
            tokio::time::sleep(StdDuration::from_millis(50)).await;
        }
    }
}

async fn rows(clickhouse: &ClickHouseClient, sql: &str) -> TestResult<Vec<Value>> {
    Ok(clickhouse.query_json_rows(sql).await?)
}

/// A server that takes no telemetry keeps no trap, and its monitors judge the traps all the same.
#[tokio::test]
async fn a_server_judges_traps_whether_or_not_it_keeps_telemetry() -> TestResult {
    for (is_ingestion_off, kept) in [("false", vec!["switch-1"]), ("true", vec![])] {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let Some((database, clickhouse)) = fresh_clickhouse().await? else {
            return Ok(());
        };
        let settings = [
            ("CLICKHOUSE_DATABASE", database.database()),
            ("DISABLE_TELEMETRY_INGESTION", is_ingestion_off),
        ];
        let composition = composition(&services, &settings).await?;
        let pool = composition.datastores.postgres.clone();
        let switch = WatchedSwitch::new(&pool).await?;
        queue_without_a_clock(&pool).await?;
        let jobs = workers::start(&composition).await?;
        switch.says_that_a_port_is_down(&pool).await?;
        composition.gate.begin_shutdown();
        tokio::time::timeout(LIMIT, jobs.driver).await???;

        let sql = "SELECT attributes['oneuptime.service.name'] AS service FROM LogItemV3";
        let kept: Vec<Value> = kept.iter().map(|name| json!({ "service": name })).collect();
        assert_eq!(rows(&clickhouse, sql).await?, kept, "{is_ingestion_off}");
    }
    Ok(())
}

/// The log of a trap as an earlier build of this server wrote it: a row of its own for each
/// device's traps, or for the project's when it knew no sender.
fn as_an_earlier_build(project: Uuid, device: Option<&str>, written: DateTime<Utc>) -> Value {
    let id = Uuid::now_v7().to_string();
    let mut attributes = json!({ "snmpTrap.oid": LINK_DOWN, "snmpTrap.sourceIp": "10.90.0.1" });
    let (entity, entity_type) = match device {
        Some(name) => {
            attributes["networkDevice.name"] = json!(name);
            (Uuid::new_v4(), "NetworkDevice")
        }
        None => {
            attributes["snmpTrap.unmatched"] = json!("true");
            (project, "Project")
        }
    };
    let keys: Vec<&String> = attributes
        .as_object()
        .into_iter()
        .flat_map(|all| all.keys())
        .collect();
    json!({
        "_id": id,
        "createdAt": format_clickhouse_datetime(written),
        "projectId": project,
        "primaryEntityId": entity,
        "primaryEntityType": entity_type,
        "time": format_clickhouse_datetime64(written),
        "timeUnixNano": written.timestamp_nanos_opt(),
        "severityText": "INFO",
        "severityNumber": 9,
        "attributeKeys": keys,
        "attributes": attributes,
        "body": "SNMP trap 1.3.6.1.6.3.1.1.5.3 (linkDown) received from 10.90.0.1",
        "retentionDate": format_clickhouse_datetime(written + Duration::days(15)),
    })
}

async fn insert(clickhouse: &ClickHouseClient, logs: &[Value]) -> TestResult {
    let lines: Vec<String> = logs.iter().map(Value::to_string).collect();
    clickhouse
        .insert_json_each_row_bytes("LogItemV3Local", lines.join("\n").as_bytes())
        .await?;
    Ok(())
}

#[tokio::test]
async fn traps_an_earlier_build_kept_as_logs_of_no_service_become_logs_of_their_devices(
) -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let Some((_database, clickhouse)) = fresh_clickhouse_tables(&["LogItemV3"]).await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let [quarter, by_severity, gone] = [(); 3].map(|()| Uuid::new_v4());
    for (project, days, config) in [
        (quarter, 90, None),
        (
            by_severity,
            30,
            Some(json!({ "logs": { "bySeverity": { "Information": 3 } } })),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug",
                   "defaultTelemetryRetentionInDays", "telemetryRetentionConfig")
               VALUES ($1, 1, 'Kept', $1::text, $2, $3)"#,
        )
        .bind(project)
        .bind(days)
        .bind(config)
        .execute(&pool)
        .await?;
    }
    let written = Utc::now() - Duration::hours(30);
    let of_devices = [
        as_an_earlier_build(quarter, Some(" router-1 "), written),
        as_an_earlier_build(quarter, None, written),
        as_an_earlier_build(by_severity, Some("it's \\ a switch"), written),
    ];
    insert(&clickhouse, &of_devices).await?;
    // What stays as it is: what a project left that is gone, the trap's log as it is filed now, and
    // another log of a device.
    let mut filed = as_an_earlier_build(quarter, Some("router-1"), written);
    filed["primaryEntityType"] = json!("OpenTelemetry");
    let mut other = as_an_earlier_build(quarter, Some("router-1"), written);
    other["attributes"] = json!({ "networkDevice.name": "router-1" });
    let others = [
        as_an_earlier_build(gone, Some("router-1"), written),
        filed,
        other,
    ];
    insert(&clickhouse, &others).await?;

    let env = services.env(&[]);
    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        None,
        &env,
        concat!("snmp-traps-", "encryption-0123456789").to_string(),
        None,
    );
    let repaired = async || -> TestResult<Vec<Value>> {
        runner
            .run_domain_migration("Repair:SnmpTrapsFiledUnderTheirServices")
            .await?;
        let until = tokio::time::Instant::now() + LIMIT;
        let running = "SELECT mutation_id FROM system.mutations WHERE database = currentDatabase() AND NOT is_done";
        while !rows(&clickhouse, running).await?.is_empty() {
            if tokio::time::Instant::now() > until {
                return Err("the old rows are not deleted".into());
            }
            tokio::time::sleep(StdDuration::from_millis(100)).await;
        }
        rows(
            &clickhouse,
            "SELECT _id, toString(primaryEntityId) AS service, primaryEntityType AS type, severityText AS severity,
                    attributes['oneuptime.service.name'] AS name, length(entityKeys) AS keys, body, toString(time) AS time,
                    toInt32(dateDiff('day', createdAt, retentionDate)) AS days
             FROM LogItemV3 ORDER BY _id",
        )
        .await
    };
    let first = repaired().await?;

    let service = async |project: Uuid, name: &str| -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"SELECT "_id" FROM "Service" WHERE "projectId" = $1 AND "telemetryServiceName" = $2"#,
        )
        .bind(project)
        .bind(name)
        .fetch_one(&pool)
        .await?)
    };
    let mut expected = Vec::new();
    for (log, (project, name, days)) in of_devices.iter().zip([
        (quarter, "router-1", 90),
        (quarter, "network-devices", 90),
        (by_severity, "it's \\ a switch", 3),
    ]) {
        expected.push(json!({
            "_id": log["_id"], "service": service(project, name).await?, "type": "OpenTelemetry",
            "severity": "Information", "name": name, "keys": 1, "body": log["body"],
            "time": log["time"], "days": days,
        }));
    }
    for log in &others {
        expected.push(json!({
            "_id": log["_id"], "service": log["primaryEntityId"], "type": log["primaryEntityType"],
            "severity": "INFO", "name": "", "keys": 0, "body": log["body"],
            "time": log["time"], "days": 15,
        }));
    }
    let id = |row: &Value| row["_id"].as_str().unwrap_or_default().to_string();
    expected.sort_by_key(id);
    assert_eq!(first, expected);

    // Again, after a run that was ended before it deleted the old rows. They go in one by one:
    // ClickHouse leaves out a block of rows it has had already.
    for log in &of_devices {
        insert(&clickhouse, std::slice::from_ref(log)).await?;
    }
    let count = "SELECT toInt32(count()) AS logs FROM LogItemV3";
    assert_eq!(
        rows(&clickhouse, count).await?,
        [json!({ "logs": expected.len() + of_devices.len() })]
    );
    assert_eq!(repaired().await?, expected);
    pool.close().await;
    Ok(())
}
