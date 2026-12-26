//! The names a project's naming rules give the devices an import makes. All that is known of a
//! host is what the rules go by: in the preview as at the import, and for a person's import as for
//! an auto import rule's.

use crate::auto_import::{device, hooked_deps, insert_rule, insert_scan, project_and_probe};
use crate::discovery_imports::fleet;
use crate::support::{keyless, run_job, TestResult};
use ou_domain_core::infra_jobs::auto_import::PROCESS_AUTO_IMPORT_RULES;
use ou_domain_core::network_naming::{load_context, preview};
use serde_json::{json, Value};
use sqlx::PgConnection;
use uuid::Uuid;

/// Rules that go by the MAC address: the menu boards have a row each in a table, the other
/// devices of their maker begin alike, and the rest are called by the whole address.
async fn name_by_mac_address(conn: &mut PgConnection, project: Uuid) -> Result<(), sqlx::Error> {
    let boards = json!([{ "key": "00-05-0B-B0-7F-01", "value": "MNUPLR01" }]);
    let players = json!({
        "schemaVersion": 1, "filterCondition": "All",
        "filters": [{ "field": "macAddressPattern", "operator": "StartsWith", "value": "00050b" }]
    });
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceNamingRule" ("version", "projectId", "name", "priority",
             "namePattern", "criteria", "lookupKey", "lookupEntries")
           VALUES (1, $1, 'Boards', 3, 'UN1216{lookup}', NULL, 'macAddress', $2),
                  (1, $1, 'Players', 2, 'PLAYER-{nn}', $3, NULL, NULL),
                  (1, $1, 'Others', 1, 'DEV-{mac}', NULL, NULL, NULL)"#,
    )
    .bind(project)
    .bind(boards)
    .bind(players)
    .execute(conn)
    .await?;
    Ok(())
}

/// What a scan found: three devices whose MAC address it read, and one that answered pings alone.
fn hosts() -> Value {
    json!([
        { "ipAddress": "10.0.0.31", "sysName": "dmb-31", "snmpReachable": true,
          "scannedMacAddress": "00:05:0b:b0:7f:01" },
        { "ipAddress": "10.0.0.32", "sysName": "dmb-32", "snmpReachable": true,
          "scannedMacAddress": "00:05:0b:b0:7f:02" },
        { "ipAddress": "10.0.0.33", "sysName": "till-33", "snmpReachable": true,
          "scannedMacAddress": "02:00:00:00:00:33" },
        { "ipAddress": "10.0.0.34", "snmpReachable": false }
    ])
}

/// What each of them is called. The rules cannot name the last, so it goes by its address.
const NAMES: [(&str, &str); 4] = [
    ("10.0.0.31", "UN1216MNUPLR01"),
    ("10.0.0.32", "PLAYER-01"),
    ("10.0.0.33", "DEV-020000000033"),
    ("10.0.0.34", "10.0.0.34"),
];

/// A rule that brings in all a scan of `10.0.0.0/24` finds.
async fn import_everything(conn: &mut PgConnection, project: Uuid) -> Result<(), sqlx::Error> {
    let subnet = Some("10.0.0.0/24");
    insert_rule(conn, project, "all", subnet, None, true, false, None).await?;
    Ok(())
}

/// The site with the code 1216, and the rule that puts devices there: those of a subnet, or those
/// of a name.
async fn unit_1216(
    conn: &mut PgConnection,
    project: Uuid,
    subnet: Option<&str>,
    name: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let site: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkSite" ("version", "projectId", "name", "slug", "code")
           VALUES (1, $1, 'Unit 1216', 'unit-' || gen_random_uuid(), '1216') RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSiteAssignmentRule" ("version", "projectId", "siteId", "subnetCidr",
             "hostnamePattern")
           VALUES (1, $1, $2, $3, $4)"#,
    )
    .bind(project)
    .bind(site)
    .bind(subnet)
    .bind(name)
    .execute(conn)
    .await?;
    Ok(site)
}

#[tokio::test]
async fn a_scans_host_is_imported_by_its_mac_address_under_the_name_its_preview_shows() -> TestResult
{
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, &pool).await?;
    let mut conn = keyless(&db).await?;
    name_by_mac_address(&mut conn, fleet.project).await?;
    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryScan" SET "discoveredDevices" = $2 WHERE "_id" = $1"#,
    )
    .bind(fleet.scan)
    .bind(hosts())
    .execute(&mut conn)
    .await?;
    let body = fleet.body(&NAMES.map(|(address, _)| address))?;
    let asked = fleet.asker().read_scan_hosts(&body).await;
    let (hosts, short) = asked.map_err(|err| err.message().to_string())?;
    let shown = preview(load_context(&pool, fleet.project).await?, &hosts, short);
    let shown = shown["items"].as_array().ok_or("a list of names")?;
    assert_eq!(shown.len(), NAMES.len());

    fleet.imported(&body).await?;
    for (shown, (address, name)) in shown.iter().zip(NAMES) {
        let device = fleet.device(address).await?;
        assert_eq!(device["name"], name, "{address}");
        if name == address {
            // Each rule needs what nobody knows of it, and the first one's reason is told.
            assert_eq!(shown["outcome"], "MissingValue");
            assert_eq!(shown["ruleName"], "Boards");
            assert_eq!(shown["missing"], "lookup");
            assert_eq!(device["ruleAssignedName"], Value::Null);
        } else {
            assert_eq!(shown["outcome"], "Named", "{address}");
            assert_eq!(shown["name"], name, "{address}");
            assert_eq!(device["ruleAssignedName"], name, "{address}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_host_that_an_auto_import_rule_brings_in_is_named_by_its_mac_address() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let (project, probe) = project_and_probe(&mut conn).await?;
    name_by_mac_address(&mut conn, project).await?;
    import_everything(&mut conn, project).await?;
    let (status, hosts) = ("Completed", hosts());
    insert_scan(&mut conn, project, probe, status, None, Some(1), hosts).await?;
    run_job(&hooked_deps(&pool)?, PROCESS_AUTO_IMPORT_RULES).await??;
    for (address, name) in NAMES {
        let device = device(&pool, project, address).await?;
        assert_eq!(device["name"], name, "{address}");
    }
    Ok(())
}

/// A scan looks up the names of its hosts when all else is done. An auto import rule brings the
/// hosts in before that.
#[tokio::test]
async fn a_device_made_before_the_scan_knew_its_name_is_named_by_the_rules_once_it_does(
) -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let (project, probe) = project_and_probe(&mut conn).await?;
    let site = unit_1216(&mut conn, project, None, Some("*.unit1216.example.com")).await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceNamingRule" ("version", "projectId", "name",
             "discoveredNamePattern", "namePattern")
           VALUES (1, $1, 'Boards', 'dmb-*', 'UN{site.code}DMB{nn}')"#,
    )
    .bind(project)
    .execute(&mut conn)
    .await?;
    import_everything(&mut conn, project).await?;
    let (status, so_far) = ("In Progress", Some("Found 2 hosts so far."));
    let hosts = json!([
        { "ipAddress": "10.0.0.51", "snmpReachable": false },
        { "ipAddress": "10.0.0.52", "snmpReachable": false }
    ]);
    let scan = insert_scan(&mut conn, project, probe, status, so_far, None, hosts).await?;
    let deps = hooked_deps(&pool)?;
    run_job(&deps, PROCESS_AUTO_IMPORT_RULES).await??;
    for address in ["10.0.0.51", "10.0.0.52"] {
        let device = device(&pool, project, address).await?;
        assert_eq!(device["name"], address);
    }

    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryScan" SET "status" = 'Completed', "completedAt" = now(),
             "autoImportProcessedAt" = NULL, "discoveredDevices" = $2
           WHERE "_id" = $1"#,
    )
    .bind(scan)
    .bind(json!([
        { "ipAddress": "10.0.0.51", "snmpReachable": false,
          "dnsHostname": "dmb-5.unit1216.example.com" },
        { "ipAddress": "10.0.0.52", "snmpReachable": false,
          "dnsHostname": "till-2.unit1216.example.com" }
    ]))
    .execute(&mut conn)
    .await?;
    run_job(&deps, PROCESS_AUTO_IMPORT_RULES).await??;
    let board = device(&pool, project, "10.0.0.51").await?;
    for (column, value) in [
        ("name", "UN1216DMB01"),
        ("ruleAssignedName", "UN1216DMB01"),
        ("discoveredName", "dmb-5.unit1216.example.com"),
        ("discoveredNameSource", "dns-name"),
        ("dnsName", "dmb-5.unit1216.example.com"),
        ("siteId", site.to_string().as_str()),
    ] {
        assert_eq!(board[column], value, "{column}");
    }
    // No rule is about the other one, so it goes by the name the scan found.
    let till = device(&pool, project, "10.0.0.52").await?;
    assert_eq!(till["name"], "till-2.unit1216.example.com");
    assert_eq!(till["ruleAssignedName"], Value::Null);
    Ok(())
}

/// The switch it was seen on is in no site, and a site rule is about its address.
#[tokio::test]
async fn a_discovered_device_is_named_by_the_site_that_the_site_rules_put_it_in() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, &pool).await?;
    let mut conn = keyless(&db).await?;
    let site = unit_1216(&mut conn, fleet.project, Some("10.0.0.0/24"), None).await?;
    let endpoint: Uuid = sqlx::query_scalar(
        r#"WITH "rule" AS (
             INSERT INTO "NetworkDeviceNamingRule" ("version", "projectId", "name", "namePattern")
             VALUES (1, $1, 'Units', 'UN{site.code}-{nn}')
           ), "switch" AS (
             INSERT INTO "NetworkDevice" ("version", "projectId", "name", "slug", "hostname", "probeId")
             VALUES (1, $1, 'Switch', 'switch-' || gen_random_uuid(), '10.0.9.1', $2)
             RETURNING "_id"
           )
           INSERT INTO "NetworkEndpoint" ("version", "projectId", "macAddress", "ipAddress",
             "attachedNetworkDeviceId", "lastSeenAt")
           SELECT 1, $1, 'aa:bb:cc:00:00:01', '10.0.0.61', "_id", now() FROM "switch"
           RETURNING "_id""#,
    )
    .bind(fleet.project)
    .bind(fleet.probe)
    .fetch_one(&mut conn)
    .await?;
    let body = json!({ "endpointIds": [endpoint.to_string()], "settings": {} });
    let body = body.as_object().ok_or("a body")?;
    let asked = fleet.asker().import_endpoints(body).await;
    asked.map_err(|err| err.message().to_string())?;
    fleet.run().await?;
    let device = fleet.device("10.0.0.61").await?;
    assert_eq!(device["name"], "UN1216-01");
    assert_eq!(device["siteId"], site.to_string());
    Ok(())
}
