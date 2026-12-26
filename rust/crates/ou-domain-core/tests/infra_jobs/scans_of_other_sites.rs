//! What a finished scan changes of the devices the project has: those its probe knows, and no
//! others. Sites number their networks alike, so each store here has its own device at
//! `10.0.0.5`, polled by the store's own probe. The site rules go by host names, and each store
//! has an alert policy: a device that took another store's name would move there, and the policy
//! of its own store would delete its monitor.

use crate::auto_import::{hooked_deps, insert_scan};
use crate::support::{keyless, run_job, TestResult};
use ou_domain_core::infra_jobs::alert_policies::RECONCILE_POLICIES;
use ou_domain_core::infra_jobs::auto_import::PROCESS_AUTO_IMPORT_RULES;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::collections::BTreeSet;
use uuid::Uuid;

/// A store: a site whose default probe polls it, a rule that brings it the devices with a name
/// of its own, and an alert policy.
struct Store {
    probe: Uuid,
    site: Uuid,
    policy: Uuid,
}

/// A project, and the status of its monitors that are up.
async fn retail(conn: &mut PgConnection) -> Result<(Uuid, Uuid), sqlx::Error> {
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("name", "slug", "version")
           VALUES ('Retail', 'retail-' || gen_random_uuid(), 1) RETURNING "_id""#,
    )
    .fetch_one(&mut *conn)
    .await?;
    let operational: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" ("projectId", "name", "slug", "color", "priority",
             "isOperationalState", "version")
           VALUES ($1, 'Operational', 'operational-' || gen_random_uuid(), '#00ff00', 1, TRUE, 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(conn)
    .await?;
    Ok((project, operational))
}

/// A Network Device template, which one alert policy may use.
async fn add_template(
    conn: &mut PgConnection,
    project: Uuid,
    operational: Uuid,
) -> Result<Uuid, sqlx::Error> {
    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": operational.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "networkDeviceMonitor": { "networkDeviceId": "template" },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": { "monitorCriteriaInstanceArray": [] }
                    }
                }
            }]
        }
    });
    sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplate" ("projectId", "templateName", "slug", "monitorType",
             "monitorName", "monitoringInterval", "monitorSteps", "version")
           VALUES ($1, 'Device Health', 'device-health-' || gen_random_uuid(), 'Network Device',
             'Health', '*/5 * * * *', $2, 1) RETURNING "_id""#,
    )
    .bind(project)
    .bind(steps)
    .fetch_one(conn)
    .await
}

async fn add_probe(
    conn: &mut PgConnection,
    project: Uuid,
    name: &str,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Probe" ("projectId", "name", "slug", "key", "probeVersion", "version")
           VALUES ($1, $2, 'probe-' || gen_random_uuid(), gen_random_uuid()::text, '1.0.0', 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(name)
    .fetch_one(conn)
    .await
}

/// The store that `number` names: its devices are called `*.store-<number>.corp.example.com`.
async fn open_store(
    conn: &mut PgConnection,
    (project, operational): (Uuid, Uuid),
    number: &str,
) -> Result<Store, sqlx::Error> {
    let probe = add_probe(conn, project, number).await?;
    let site: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkSite" ("projectId", "name", "slug", "probeId", "version")
           VALUES ($1, 'Store ' || $2, 'store-' || gen_random_uuid(), $3, 1) RETURNING "_id""#,
    )
    .bind(project)
    .bind(number)
    .bind(probe)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSiteAssignmentRule" ("projectId", "siteId", "hostnamePattern", "version")
           VALUES ($1, $2, '*.store-' || $3 || '.corp.example.com', 1)"#,
    )
    .bind(project)
    .bind(site)
    .bind(number)
    .execute(&mut *conn)
    .await?;
    let template = add_template(conn, project, operational).await?;
    let policy = sqlx::query_scalar(
        r#"INSERT INTO "NetworkAlertPolicy" ("projectId", "name", "isEnabled", "monitorTemplateId",
             "scope", "version")
           VALUES ($1, 'Store ' || $2, TRUE, $3, $4, 1) RETURNING "_id""#,
    )
    .bind(project)
    .bind(number)
    .bind(template)
    .bind(json!({ "siteIds": [site.to_string()] }))
    .fetch_one(conn)
    .await?;
    Ok(Store {
        probe,
        site,
        policy,
    })
}

/// A device that discovery named `name`, by what `source` says.
struct Device<'a> {
    address: &'a str,
    name: &'a str,
    source: &'a str,
    dns_name: Option<&'a str>,
    details: Value,
    site: Uuid,
    probe: Option<Uuid>,
}

impl Device<'_> {
    async fn add(self, conn: &mut PgConnection, project: Uuid) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r#"INSERT INTO "NetworkDevice" ("projectId", "name", "slug", "hostname", "dnsName",
                 "discoveredName", "discoveredNameSource", "discoveredDetails", "siteId", "probeId",
                 "monitoringMethod", "createdAt", "version")
               VALUES ($1, $2, 'device-' || gen_random_uuid(), $3, $4, $2, $5, $6, $7, $8, 'Probe',
                 now() - interval '30 days', 1)
               RETURNING "_id""#,
        )
        .bind(project)
        .bind(self.name)
        .bind(self.address)
        .bind(self.dns_name)
        .bind(self.source)
        .bind(Some(self.details).filter(Value::is_object))
        .bind(self.site)
        .bind(self.probe)
        .fetch_one(conn)
        .await
    }
}

/// `value` as `scan` read it, `hours` ago.
fn read_by_scan(value: &str, scan: Uuid, hours: i64) -> Value {
    json!({
        "value": value,
        "method": "snmp",
        "readBy": { "type": "discoveryScan", "id": scan.to_string(), "name": "Store" },
        "readAt": (chrono::Utc::now() - chrono::Duration::hours(hours)).to_rfc3339(),
    })
}

async fn row(pool: &PgPool, device: Uuid) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT to_jsonb(d) FROM "NetworkDevice" d WHERE "_id" = $1"#)
        .bind(device)
        .fetch_one(pool)
        .await
}

/// The device's monitors that a policy made, each with the policy.
async fn monitors(pool: &PgPool, device: Uuid) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "_id", "networkAlertPolicyId" FROM "Monitor"
           WHERE "autoProvisionedNetworkDeviceId" = $1 AND "networkAlertPolicyId" IS NOT NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(device)
    .fetch_all(pool)
    .await
}

fn keys(details: &Value) -> BTreeSet<&str> {
    details
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, _)| key.as_str())
        .collect()
}

#[tokio::test]
async fn a_scan_changes_the_device_its_probe_knows_and_none_of_another_site() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let (project, operational) = retail(&mut conn).await?;
    let one = open_store(&mut conn, (project, operational), "0001").await?;
    let two = open_store(&mut conn, (project, operational), "0002").await?;
    let earlier = insert_scan(
        &mut conn,
        project,
        two.probe,
        "Failed",
        None,
        Some(5),
        json!([]),
    )
    .await?;
    let till = |name, source, details, store: &Store| Device {
        address: "10.0.0.5",
        name,
        source,
        dns_name: None,
        details,
        site: store.site,
        probe: Some(store.probe),
    };
    let first = till("10.0.0.5", "address", Value::Null, &one)
        .add(&mut conn, project)
        .await?;
    let second = till(
        "TILL",
        "netbios-name",
        json!({ "netbiosName": read_by_scan("TILL", earlier, 5) }),
        &two,
    )
    .add(&mut conn, project)
    .await?;
    let deps = hooked_deps(&pool)?;
    run_job(&deps, RECONCILE_POLICIES).await??;
    let watched = monitors(&pool, second).await?;
    assert_eq!(
        watched
            .iter()
            .map(|(_, policy)| *policy)
            .collect::<Vec<_>>(),
        [two.policy]
    );
    let before = row(&pool, second).await?;

    insert_scan(
        &mut conn,
        project,
        one.probe,
        "Completed",
        None,
        Some(1),
        json!([{
            "ipAddress": "10.0.0.5", "snmpReachable": true, "sysName": "till-1",
            "dnsHostname": "till-1.store-0001.corp.example.com", "model": "T-1000",
            "serialNumber": "SN-0001", "scannedMacAddress": "00:00:5e:00:53:01"
        }]),
    )
    .await?;
    run_job(&deps, PROCESS_AUTO_IMPORT_RULES).await??;

    let named = row(&pool, first).await?;
    assert_eq!(named["name"], json!("till-1"));
    assert_eq!(
        named["dnsName"],
        json!("till-1.store-0001.corp.example.com")
    );
    assert_eq!(
        named["discoveredDetails"]["serialNumber"]["value"],
        json!("SN-0001")
    );
    assert_eq!(
        row(&pool, second).await?,
        before,
        "the other store's device is as it was"
    );
    assert_eq!(monitors(&pool, second).await?, watched);
    Ok(())
}

#[tokio::test]
async fn where_a_probe_cannot_tell_which_device_it_found_none_is_changed() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let (project, operational) = retail(&mut conn).await?;
    let one = open_store(&mut conn, (project, operational), "0001").await?;
    let two = open_store(&mut conn, (project, operational), "0002").await?;
    let mut devices = Vec::new();
    // Two of the first store that no probe polls, and one in each store that its probe does.
    for (address, name, store, probe) in [
        ("10.0.0.6", "scale", &one, None),
        ("10.0.0.6", "scale-old", &one, None),
        ("10.0.0.5", "till-one", &one, Some(one.probe)),
        ("10.0.0.5", "till-two", &two, Some(two.probe)),
    ] {
        let device = Device {
            address,
            name,
            source: "netbios-name",
            dns_name: None,
            details: Value::Null,
            site: store.site,
            probe,
        };
        devices.push(device.add(&mut conn, project).await?);
    }
    let mut before = Vec::new();
    for device in &devices {
        before.push(row(&pool, *device).await?);
    }
    let host = |address: &str| {
        json!([{
            "ipAddress": address, "snmpReachable": true, "sysName": "somebody",
            "serialNumber": "SN-0009"
        }])
    };
    // A probe that polls nothing and is no site's: nothing says where it looks.
    let visitor = add_probe(&mut conn, project, "Visitor").await?;
    for (probe, hosts) in [(one.probe, host("10.0.0.6")), (visitor, host("10.0.0.5"))] {
        insert_scan(&mut conn, project, probe, "Completed", None, Some(1), hosts).await?;
    }
    run_job(&hooked_deps(&pool)?, PROCESS_AUTO_IMPORT_RULES).await??;
    for (device, before) in devices.iter().zip(before) {
        assert_eq!(row(&pool, *device).await?, before);
    }
    Ok(())
}

/// Earlier versions wrote what a scan of the first store found onto the devices of the second one.
#[tokio::test]
async fn what_another_networks_scan_left_goes_with_the_next_one_that_knows_the_device() -> TestResult
{
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let (project, operational) = retail(&mut conn).await?;
    let one = open_store(&mut conn, (project, operational), "0001").await?;
    let two = open_store(&mut conn, (project, operational), "0002").await?;
    let spare = add_probe(&mut conn, project, "Spare of store 0002").await?;
    let mut finished = Vec::new();
    for probe in [one.probe, spare] {
        let scan = insert_scan(
            &mut conn,
            project,
            probe,
            "Completed",
            None,
            Some(9),
            json!([]),
        )
        .await?;
        finished.push(scan);
    }
    sqlx::query(r#"UPDATE "NetworkDeviceDiscoveryScan" SET "autoImportProcessedAt" = now()"#)
        .execute(&mut conn)
        .await?;
    let (of_one, of_spare) = (finished[0], finished[1]);
    // What the first store's scan read of a machine there, on a device of the second store.
    let left = |address, name, dns_name, site| Device {
        address,
        name,
        source: "system-name",
        dns_name: Some(dns_name),
        details: json!({
            "sysName": read_by_scan(name, of_one, 9),
            "dnsName": read_by_scan(dns_name, of_one, 9),
            "serialNumber": read_by_scan("SN-0001", of_one, 9),
            "scannedMacAddress": read_by_scan("00:00:5e:00:53:01", of_one, 9),
            "foundBy": { "readBy": { "type": "discoveryScan", "id": of_one.to_string() },
                         "readAt": "2026-12-01T00:00:00.000Z" },
            "macAddress": { "value": "00:00:5e:00:53:02", "method": "arpTable",
                            "readBy": { "type": "networkDevice", "id": Uuid::new_v4().to_string() },
                            "readAt": "2026-12-01T00:00:00.000Z" },
        }),
        site,
        probe: Some(two.probe),
    };
    let till = left(
        "10.0.0.5",
        "till-1",
        "till-1.store-0001.corp.example.com",
        two.site,
    )
    .add(&mut conn, project)
    .await?;
    let door = left(
        "10.0.0.8",
        "door-1",
        "door-1.store-0001.corp.example.com",
        two.site,
    )
    .add(&mut conn, project)
    .await?;
    // This one was moved to the first store by its new name, which has no device there itself.
    let printer = left(
        "10.0.0.7",
        "printer-1",
        "printer-1.store-0001.corp.example.com",
        one.site,
    )
    .add(&mut conn, project)
    .await?;
    // Read by the second probe of the second store, which polls another device there.
    let camera = Device {
        address: "10.0.0.9",
        name: "camera-2",
        source: "system-name",
        dns_name: None,
        details: json!({ "serialNumber": read_by_scan("SN-0002", of_spare, 9) }),
        site: two.site,
        probe: Some(two.probe),
    }
    .add(&mut conn, project)
    .await?;
    Device {
        address: "10.0.0.10",
        name: "camera-3",
        source: "system-name",
        dns_name: None,
        details: Value::Null,
        site: two.site,
        probe: Some(spare),
    }
    .add(&mut conn, project)
    .await?;
    let deps = hooked_deps(&pool)?;
    run_job(&deps, RECONCILE_POLICIES).await??;
    let policies = |monitors: Vec<(Uuid, Uuid)>| -> Vec<Uuid> {
        monitors.into_iter().map(|(_, policy)| policy).collect()
    };
    assert_eq!(policies(monitors(&pool, printer).await?), [one.policy]);

    let ping_only = |address: &str| json!({ "ipAddress": address, "snmpReachable": false });
    let answers = |address: &str, name: &str| {
        json!({
            "ipAddress": address, "snmpReachable": true, "sysName": name,
            "dnsHostname": format!("{name}.store-0002.corp.example.com")
        })
    };
    let hosts = json!([
        answers("10.0.0.5", "till-2"),
        answers("10.0.0.7", "printer-2"),
        ping_only("10.0.0.8"),
        ping_only("10.0.0.9"),
    ]);
    insert_scan(
        &mut conn,
        project,
        two.probe,
        "Completed",
        None,
        Some(1),
        hosts,
    )
    .await?;
    run_job(&deps, PROCESS_AUTO_IMPORT_RULES).await??;

    for (device, name) in [(till, "till-2"), (printer, "printer-2")] {
        let now = row(&pool, device).await?;
        assert_eq!(now["name"], json!(name));
        assert_eq!(
            now["dnsName"],
            json!(format!("{name}.store-0002.corp.example.com"))
        );
        assert_eq!(now["siteId"], json!(two.site.to_string()), "{name}");
        let details = &now["discoveredDetails"];
        assert_eq!(details["sysName"]["value"], json!(name));
        assert_eq!(
            keys(details),
            BTreeSet::from(["dnsName", "foundBy", "macAddress", "sysName"]),
            "{name} keeps only what this scan and its router read"
        );
        assert_eq!(policies(monitors(&pool, device).await?), [two.policy]);
    }
    // Nothing named the door now: it goes by the name it has until something does.
    let unnamed = row(&pool, door).await?;
    assert_eq!(unnamed["name"], json!("door-1"));
    assert_eq!(unnamed["discoveredNameSource"], json!("address"));
    assert_eq!(unnamed["dnsName"], Value::Null);
    assert_eq!(
        keys(&unnamed["discoveredDetails"]),
        BTreeSet::from(["foundBy", "macAddress"])
    );
    assert_eq!(
        row(&pool, camera).await?["discoveredDetails"]["serialNumber"]["value"],
        json!("SN-0002"),
        "a scan of the same site says something of its device"
    );

    insert_scan(
        &mut conn,
        project,
        two.probe,
        "Completed",
        None,
        Some(0),
        json!([{ "ipAddress": "10.0.0.8", "snmpReachable": false, "netbiosName": "DOOR-2" }]),
    )
    .await?;
    run_job(&deps, PROCESS_AUTO_IMPORT_RULES).await??;
    assert_eq!(row(&pool, door).await?["name"], json!("DOOR-2"));
    Ok(())
}
