//! Whose the traffic is that a router reports: every device's that has the router's address, on a
//! project's own probe and on one that all projects share (#18187). An archived device is one of
//! them, and what it logs is its own too (#18182). A device that was added by its DNS name has the
//! address that its probe polls it at (#18717).

use chrono::Utc;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::probe_flow_syslog::{build_network_flow_v1_rows, build_probe_syslog_logs};
use ou_monitor::snmp_trap_routing::lookup_device_tiers_by_probe_and_source;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

async fn project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" ("version", "name", "slug") VALUES (1, $1, $1) RETURNING "_id""#,
    )
    .bind(name)
    .fetch_one(pool)
    .await
}

/// A probe of `project`, or one that all projects share.
async fn probe(pool: &PgPool, project: Option<Uuid>, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Probe" ("version", "projectId", "isGlobalProbe", "name", "slug", "key",
                                "probeVersion")
           VALUES (1, $1, $2, $3, $3, $3, '18.8.0') RETURNING "_id""#,
    )
    .bind(project)
    .bind(project.is_none())
    .bind(name)
    .fetch_one(pool)
    .await
}

/// A device of `project` that `probe` polls.
async fn device(
    pool: &PgPool,
    project: Uuid,
    probe: Uuid,
    hostname: &str,
    other_addresses: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" ("version", "projectId", "probeId", "name", "slug",
                                        "hostname", "otherAddresses")
           VALUES (1, $1, $2, 'Router', $3, $4, $5) RETURNING "_id""#,
    )
    .bind(project)
    .bind(probe)
    .bind(Uuid::new_v4().to_string())
    .bind(hostname)
    .bind(other_addresses)
    .fetch_one(pool)
    .await
}

/// Whose two flow records of `exporter` are, sent to `probe` at once: each as its project and its
/// device.
async fn owners(
    pool: &PgPool,
    probe: Uuid,
    probe_project: Option<Uuid>,
    exporter: &str,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    let flows = [1024, 2048].map(|octets| {
        json!({
            "exporterIpAddress": exporter, "sourceIpAddress": "10.90.1.5",
            "destinationIpAddress": "192.0.2.8", "sourcePort": 54321, "destinationPort": 443,
            "protocolNumber": 6, "octets": octets, "packets": 10,
        })
    });
    let now = Utc::now();
    let rows =
        build_network_flow_v1_rows(pool, probe, probe_project, &flows, None, now, false).await?;
    let ids: HashSet<String> = rows.iter().map(|row| row["_id"].to_string()).collect();
    assert_eq!(
        ids.len(),
        rows.len(),
        "each row is one of its own: {rows:?}"
    );
    let [first, second] = [1024, 2048].map(|octets| {
        let of_flow = rows.iter().filter(|row| row["octets"] == octets);
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        let mut owners: Vec<_> = of_flow
            .map(|row| (text(&row["projectId"]), text(&row["networkDeviceId"])))
            .collect();
        owners.sort();
        owners
    });
    assert_eq!(first, second, "each record is stored for the same devices");
    Ok(first)
}

#[tokio::test]
async fn a_flow_is_stored_for_every_device_that_has_the_address_it_came_from(
) -> Result<(), TestError> {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let acme = project(&pool, "acme").await?;
    let globex = project(&pool, "globex").await?;
    let shared = probe(&pool, None, "shared").await?;
    let own = probe(&pool, Some(acme), "own").await?;
    let of_other_site = probe(&pool, Some(acme), "other-site").await?;

    // The same router in two projects that share a probe.
    let of_acme = device(&pool, acme, shared, "10.90.0.1", None).await?;
    let of_globex = device(&pool, globex, shared, "10.90.0.1", None).await?;
    // The logical switches of one chassis.
    let one = device(&pool, acme, own, "10.90.0.2", None).await?;
    let two = device(&pool, acme, own, "10.90.0.2", None).await?;
    // What another probe of the project polls, by its address and by its name.
    let by_address = device(&pool, acme, of_other_site, "10.90.0.3", None).await?;
    let named = "router.example.com";
    let by_name = device(&pool, acme, of_other_site, named, Some("10.90.0.3")).await?;

    for (probe, probe_project, exporter, expected) in [
        (
            shared,
            None,
            "10.90.0.1",
            vec![(acme, of_acme), (globex, of_globex)],
        ),
        (own, Some(acme), "10.90.0.2", vec![(acme, one), (acme, two)]),
        (
            own,
            Some(acme),
            "10.90.0.3",
            vec![(acme, by_address), (acme, by_name)],
        ),
        // No device's yet: the project keeps them, to add the device from. The shared probe has
        // no project to keep them for.
        (own, Some(acme), "10.90.0.4", vec![(acme, acme)]),
        (shared, None, "10.90.0.4", vec![]),
    ] {
        let mut expected: Vec<_> = expected
            .into_iter()
            .map(|(project, device)| (project.to_string(), device.to_string()))
            .collect();
        expected.sort();
        let owners = owners(&pool, probe, probe_project, exporter).await?;
        assert_eq!(owners, expected, "{exporter}, on {probe_project:?}");
    }
    Ok(())
}

/// Whose a syslog message from `address` is that `probe` heard, each as its project and its
/// device.
async fn owners_of_log(
    pool: &PgPool,
    probe: Uuid,
    probe_project: Option<Uuid>,
    address: &str,
) -> Result<Vec<(Uuid, Option<Uuid>)>, sqlx::Error> {
    let message = json!({
        "sourceIpAddress": address, "facility": 23, "severity": 3,
        "hostname": "edge", "message": "Power supply 2 failed",
        "raw": "<187>Dec 25 04:00:00 edge: Power supply 2 failed",
        "receivedAt": Utc::now().to_rfc3339(),
    });
    let logs = build_probe_syslog_logs(pool, probe, probe_project, &[message], Utc::now()).await?;
    let owners = logs.iter().map(|log| (log.project_id, log.device_id));
    Ok(owners.collect())
}

/// A name that this server's DNS does not know, or does not answer for just now: the probe looked
/// it up when it last polled the device.
#[tokio::test]
async fn a_device_with_a_dns_name_has_the_address_its_probe_polls_it_at() -> Result<(), TestError> {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let acme = project(&pool, "acme").await?;
    let shared = probe(&pool, None, "shared").await?;
    let of_other_site = probe(&pool, Some(acme), "other-site").await?;
    let named = |number: u8| format!("router-{number}.invalid");
    let router = device(&pool, acme, shared, &named(1), None).await?;
    // Another probe found it there, in a network of its own, before this one took it over.
    let taken_over = device(&pool, acme, shared, &named(2), None).await?;
    for (device, polled_by) in [(router, shared), (taken_over, of_other_site)] {
        sqlx::query(r#"UPDATE "NetworkDevice" SET "discoveredDetails" = $2 WHERE "_id" = $1"#)
            .bind(device)
            .bind(json!({ "ipAddress": {
                "value": "10.90.0.7", "method": "dns", "readAt": Utc::now().to_rfc3339(),
                "readBy": { "type": "probe", "id": polled_by.to_string() },
            }}))
            .execute(&pool)
            .await?;
    }
    let of_flows = owners(&pool, shared, None, "10.90.0.7").await?;
    assert_eq!(of_flows, [(acme.to_string(), router.to_string())]);
    let of_logs = owners_of_log(&pool, shared, None, "10.90.0.7").await?;
    assert_eq!(of_logs, [(acme, Some(router))]);
    let of_traps = lookup_device_tiers_by_probe_and_source(&pool, shared, "10.90.0.7").await?;
    let of_traps: Vec<Uuid> = of_traps.by_dns.iter().map(|device| device.id).collect();
    assert_eq!(of_traps, [router]);
    Ok(())
}

/// Archiving a device takes it off the list, and it goes on collecting.
#[tokio::test]
async fn the_flows_and_the_logs_of_an_archived_device_are_its_own() -> Result<(), TestError> {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let acme = project(&pool, "acme").await?;
    for (name, probe_project) in [("own", Some(acme)), ("shared", None)] {
        let probe = probe(&pool, probe_project, name).await?;
        let router = device(&pool, acme, probe, "10.90.0.1", None).await?;
        sqlx::query(r#"UPDATE "NetworkDevice" SET "isArchived" = TRUE WHERE "_id" = $1"#)
            .bind(router)
            .execute(&pool)
            .await?;
        let of_router = [(acme.to_string(), router.to_string())];
        let of_flows = owners(&pool, probe, probe_project, "10.90.0.1").await?;
        assert_eq!(of_flows, of_router, "{name}");

        let of_logs = owners_of_log(&pool, probe, probe_project, "10.90.0.1").await?;
        assert_eq!(of_logs, [(acme, Some(router))], "{name}");
    }
    Ok(())
}
