//! A role that is limited to a label, beside one over the whole project: which packet captures it
//! stops and downloads, and which device imports it sees, stops and tries again.

use super::network_pages_pg::{
    ask, nobody_yet, read, server_for, sign_in, sign_in_holding, TestResult, OWNER, PROJECT,
};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::UserPermission;
use ou_domain_core::monitors_probes::PACKET_CAPTURE_NOT_FOUND_MESSAGE;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The label Core of the fixture, which its first probe is given here.
const CORE: &str = "70000000-0000-4000-8000-000000000001";
const PROBE_OF_THE_LABEL: &str = "61000000-0000-4000-8000-000000000001";
const OTHER_PROBE: &str = "61000000-0000-4000-8000-000000000002";
const SOMEBODY: &str = "11000000-0000-4000-8000-000000000002";
const SOMEBODY_ELSE: &str = "11000000-0000-4000-8000-000000000003";

const IMPORT_NOT_FOUND: &str = "This import was not found.";

async fn project(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(include_str!("../fixtures/network_pages.sql"))
        .execute(pool)
        .await?;
    sqlx::query(r#"INSERT INTO "ProbeLabel" ("probeId", "labelId") VALUES ($1::uuid, $2::uuid)"#)
        .bind(PROBE_OF_THE_LABEL)
        .bind(CORE)
        .execute(pool)
        .await?;
    Ok(())
}

/// `permission`, for the records that carry the label.
fn on_the_label(permission: &str) -> UserPermission {
    UserPermission::allow(permission).with_labels([CORE])
}

/// A capture that `probe` makes, with a file of two bytes.
async fn capture(pool: &PgPool, probe: &str, status: &str) -> TestResult<Uuid> {
    let file: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "File" ("version", "projectId", "name", "file", "fileType", "slug")
           VALUES (1, $1::uuid, 'capture.pcap', '\x0102'::bytea, 'application/vnd.tcpdump.pcap',
                   gen_random_uuid()::text)
           RETURNING "_id""#,
    )
    .bind(PROJECT)
    .fetch_one(pool)
    .await?;
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "PacketCapture" ("version", "projectId", "probeId", "interfaceName",
               "status", "fileId")
           VALUES (1, $1::uuid, $2::uuid, 'eth0', $3, $4) RETURNING "_id""#,
    )
    .bind(PROJECT)
    .bind(probe)
    .bind(status)
    .bind(file)
    .fetch_one(pool)
    .await?)
}

/// By the permission for the action itself, and by the read of captures where they hold one.
#[tokio::test]
async fn a_capture_is_stopped_and_downloaded_by_who_reaches_it() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    project(&pool).await?;
    let people = nobody_yet();
    let (stops, downloads) = ("CreatePacketCapture", "DownloadPacketCapture");
    let owner = sign_in(&people, OWNER, &["ProjectOwner"])?;
    let acts_on_some = vec![on_the_label(stops), on_the_label(downloads)];
    let acts_on_some = sign_in_holding(&people, SOMEBODY, acts_on_some)?;
    let reads_some = vec![
        UserPermission::allow(stops),
        UserPermission::allow(downloads),
        on_the_label("ReadPacketCapture"),
    ];
    let reads_some = sign_in_holding(&people, SOMEBODY_ELSE, reads_some)?;
    let app = server_for(&pool, people, None);
    for (who, token, reaches_every) in [
        ("the owner", &owner, true),
        ("who acts on some", &acts_on_some, false),
        ("who reads some", &reads_some, false),
    ] {
        for (probe, is_reached) in [(PROBE_OF_THE_LABEL, true), (OTHER_PROBE, reaches_every)] {
            let running = capture(&pool, probe, "Running").await?;
            let done = capture(&pool, probe, "Completed").await?;
            let stop = format!("/packet-capture/{running}/stop");
            let stop = ask(&app, token, &stop, &json!({})).await?;
            let download = format!("/packet-capture/{done}/download");
            let download = ask(&app, token, &download, &json!({})).await?;
            if is_reached {
                assert_eq!(stop, (200, json!({ "result": "ok" })), "{who}");
                let size = &download.1["sizeInBytes"];
                assert_eq!((download.0, size), (200, &json!(2)), "{who}");
            } else {
                for (status, answer) in [stop, download] {
                    let refusal = &json!(PACKET_CAPTURE_NOT_FOUND_MESSAGE);
                    assert_eq!((status, &answer["message"]), (400, refusal), "{who}");
                }
            }
            let is_asked_to_stop: bool = sqlx::query_scalar(
                r#"SELECT "stopRequestedAt" IS NOT NULL FROM "PacketCapture" WHERE "_id" = $1"#,
            )
            .bind(running)
            .fetch_one(&pool)
            .await?;
            assert_eq!(is_asked_to_stop, is_reached, "{who}");
        }
    }
    Ok(())
}

/// A finished scan of `probe`, which found two hosts.
async fn scan(pool: &PgPool, probe: &str) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("version", "projectId", "probeId", "cidr",
               "status", "discoveredDevices")
           VALUES (1, $1::uuid, $2::uuid, '10.70.0.0/24', 'Completed',
                   '[{"ipAddress": "10.70.0.1", "isReachable": true},
                     {"ipAddress": "10.70.0.2", "isReachable": true}]'::jsonb)
           RETURNING "_id""#,
    )
    .bind(PROJECT)
    .bind(probe)
    .fetch_one(pool)
    .await?)
}

/// An import of `scan`, or of discovered devices, that `person` started. The second of its two
/// hosts failed.
async fn import(
    pool: &PgPool,
    scan: Option<Uuid>,
    person: &str,
    status: &str,
) -> TestResult<String> {
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkDeviceDiscoveryImport" ("version", "projectId",
               "networkDeviceDiscoveryScanId", "createdByUserId", "status", "settings", "hosts",
               "results", "progress")
           VALUES (1, $1::uuid, $2, $3::uuid, $4, '{"alerting": "None"}'::jsonb,
             '[{"ipAddress": "10.70.0.1"}, {"ipAddress": "10.70.0.2"}]'::jsonb,
             '[{"ipAddress": "10.70.0.1", "name": "core-1", "isPingOnly": false,
                "device": "Created", "monitor": "NotRequested"},
               {"ipAddress": "10.70.0.2", "name": "core-2", "isPingOnly": false,
                "device": "Failed", "deviceError": "No answer.", "monitor": "NotRequested"}]'::jsonb,
             '{}'::jsonb)
           RETURNING "_id""#,
    )
    .bind(PROJECT)
    .bind(scan)
    .bind(person)
    .bind(status)
    .fetch_one(pool)
    .await?;
    Ok(id.to_string())
}

/// The imports a list of them has, in their order.
fn listed(answer: &Value) -> Vec<&str> {
    let imports = answer["imports"].as_array().into_iter().flatten();
    imports.filter_map(|it| it["id"].as_str()).collect()
}

/// An import is its scan's, or, made of anything else, who started it.
#[tokio::test]
async fn an_import_is_shown_to_who_reads_what_it_was_made_of() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    project(&pool).await?;
    let people = nobody_yet();
    let owner = sign_in(&people, OWNER, &["ProjectOwner"])?;
    let sees_some = vec![
        on_the_label("ReadNetworkDeviceDiscoveryScan"),
        on_the_label("ReadNetworkEndpoint"),
        UserPermission::allow("CreateNetworkDevice"),
    ];
    let sees_some = sign_in_holding(&people, SOMEBODY, sees_some)?;
    let app = server_for(&pool, people, None);

    let scan_of_the_label = scan(&pool, PROBE_OF_THE_LABEL).await?;
    let other_scan = scan(&pool, OTHER_PROBE).await?;
    // Each finished one is older than the one under way.
    let mut finished = Vec::new();
    let mut under_way = Vec::new();
    for (status, imports) in [("Completed", &mut finished), ("Running", &mut under_way)] {
        for (scan, person) in [
            (Some(scan_of_the_label), OWNER),
            (Some(other_scan), OWNER),
            // Who started it reads it by its scan as everybody does.
            (Some(other_scan), SOMEBODY),
            (None, OWNER),
            (None, SOMEBODY),
        ] {
            imports.push(import(&pool, scan, person, status).await?);
        }
    }

    for (who, token, is_seen) in [
        ("the owner", &owner, [true; 5]),
        (
            "who sees some",
            &sees_some,
            [true, false, false, false, true],
        ),
    ] {
        let (status, active) = read(&app, token, "/network-device-discovery-import/active").await?;
        let mut expected = Vec::new();
        for (number, is_seen) in is_seen.into_iter().enumerate() {
            let (finished, under_way) = (&finished[number], &under_way[number]);
            if is_seen {
                expected.push(under_way.as_str());
            }
            let of = "/network-device-discovery-import/import";
            let shown = read(&app, token, &format!("{of}/{finished}")).await?;
            let stopped = ask(&app, token, &format!("{of}/{under_way}/stop"), &json!({})).await?;
            let retried = ask(&app, token, &format!("{of}/{finished}/retry"), &json!({})).await?;
            for (action, (status, answer)) in
                [("show", &shown), ("stop", &stopped), ("retry", &retried)]
            {
                let told = format!("{who}, {number}, {action}: {answer}");
                assert_eq!(*status, if is_seen { 200 } else { 400 }, "{told}");
                if !is_seen {
                    assert_eq!(answer["message"], json!(IMPORT_NOT_FOUND), "{told}");
                }
            }
            let (is_stopped, retries): (bool, i64) = sqlx::query_as(
                r#"SELECT "stopRequestedAt" IS NOT NULL, (SELECT COUNT(*)
                       FROM "NetworkDeviceDiscoveryImport" r WHERE r."retryOfImportId" = $2::uuid)
                   FROM "NetworkDeviceDiscoveryImport" WHERE "_id" = $1::uuid"#,
            )
            .bind(under_way)
            .bind(finished)
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                (is_stopped, retries),
                (is_seen, i64::from(is_seen)),
                "{who}, {number}"
            );
            // As they were, for the next.
            sqlx::query(
                r#"DELETE FROM "NetworkDeviceDiscoveryImport" WHERE "retryOfImportId" IS NOT NULL"#,
            )
            .execute(&pool)
            .await?;
            sqlx::query(r#"UPDATE "NetworkDeviceDiscoveryImport" SET "stopRequestedAt" = NULL"#)
                .execute(&pool)
                .await?;
        }
        assert_eq!((status, listed(&active)), (200, expected), "{who}");

        for (scan, latest, is_seen) in [
            (scan_of_the_label, &under_way[0], is_seen[0]),
            (other_scan, &under_way[2], is_seen[2]),
        ] {
            let route = format!("/network-device-discovery-import/scan/{scan}/latest");
            let (status, answer) = read(&app, token, &route).await?;
            assert_eq!(status, 200, "{who}: {answer}");
            let expected = is_seen.then_some(latest.as_str());
            assert_eq!(answer["import"]["id"].as_str(), expected, "{who}");
        }
    }
    Ok(())
}
