//! `CephResource` and the cluster's counts, from the ceph-mgr Prometheus module's series.

use crate::harness::{harness, says, text, Reading, TestResult};
use serde_json::json;

const CLUSTER: [(&str, &str); 2] = [
    ("ceph.cluster.name", "ceph-prod"),
    ("ceph.cluster.fsid", "5f3c1a9e-0000-4000-8000-000000000001"),
];

const COUNTS: &str = r#"SELECT "name", "fsid", "otelCollectorStatus", "osdCount", "osdUpCount",
      "osdInCount", "poolCount", "monCount", "healthStatus"
    FROM "CephCluster" WHERE "projectId" = $1"#;

#[tokio::test]
async fn a_ceph_cluster_s_daemons_and_pools_are_listed_and_counted() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let osd0 = [("ceph_daemon", "osd.0")];
    let osd1 = [("ceph_daemon", "osd.1")];
    let version = "ceph version 18.2.4 (e7ad5345525c7aa95470c26863873b581076945d) reef (stable)";
    h.scrape(
        &CLUSTER,
        &[
            ("ceph_health_status", 1.0, &[]),
            ("ceph_cluster_total_bytes", 1000.0, &[]),
            ("ceph_cluster_total_used_bytes", 255.0, &[]),
            (
                "ceph_mon_metadata",
                1.0,
                &[
                    ("ceph_daemon", "mon.a"),
                    ("hostname", "node1"),
                    ("ceph_version", version),
                ],
            ),
            ("ceph_mon_quorum_status", 1.0, &[("ceph_daemon", "mon.a")]),
            (
                "ceph_osd_metadata",
                1.0,
                &[
                    osd0[0],
                    ("hostname", "node1"),
                    ("device_class", "ssd"),
                    ("ceph_version", version),
                ],
            ),
            ("ceph_osd_up", 1.0, &osd0),
            ("ceph_osd_in", 1.0, &osd0),
            ("ceph_osd_stat_bytes", 500.0, &osd0),
            ("ceph_osd_stat_bytes_used", 125.0, &osd0),
            ("ceph_osd_apply_latency_ms", 2.5, &osd0),
            ("ceph_osd_up", 0.0, &osd1),
            ("ceph_osd_in", 1.0, &osd1),
            (
                "ceph_pool_metadata",
                1.0,
                &[("pool_id", "2"), ("name", "rbd")],
            ),
            ("ceph_pool_stored", 4096.0, &[("pool_id", "2")]),
            ("ceph_pool_objects", 12.0, &[("pool_id", "2")]),
        ],
    )
    .await?;

    assert_eq!(
        h.row(COUNTS).await?,
        json!({
            "name": "ceph-prod", "fsid": "5f3c1a9e-0000-4000-8000-000000000001",
            "otelCollectorStatus": "connected", "osdCount": 2, "osdUpCount": 1, "osdInCount": 2,
            "poolCount": 1, "monCount": 1, "healthStatus": 1,
        })
    );
    let rows = h
        .rows(
            r#"SELECT "kind", "externalId", "name", "hostname", "deviceClass", "isUp", "isIn",
                      "inQuorum", "statBytes", "statBytesUsed", "applyLatencyMs"::float8,
                      "storedBytes", "objects"
               FROM "CephResource" WHERE "projectId" = $1 ORDER BY "kind", "externalId""#,
        )
        .await?;
    let osd = rows
        .iter()
        .find(|row| text(row, "externalId") == "osd.0")
        .ok_or("no osd.0")?;
    says(
        osd,
        &json!({
            "kind": "Osd", "hostname": "node1", "deviceClass": "ssd", "isUp": true, "isIn": true,
            "statBytes": 500, "statBytesUsed": 125, "applyLatencyMs": 2.5,
        }),
    );
    let pool = rows
        .iter()
        .find(|row| text(row, "name") == "rbd")
        .ok_or("no pool")?;
    says(
        pool,
        &json!({"kind": "Pool", "storedBytes": 4096, "objects": 12}),
    );
    let mon = rows
        .iter()
        .find(|row| text(row, "externalId") == "mon.a")
        .ok_or("no mon.a")?;
    says(mon, &json!({"kind": "Mon", "inQuorum": true}));
    Ok(())
}

/// The parts in which the scrape of a large cluster comes: the second names no monitor, and says
/// nothing of the cluster's health.
const PARTS: [&[Reading<'static>]; 2] = [
    &[
        ("ceph_health_status", 1.0, &[]),
        ("ceph_mon_metadata", 1.0, &[("ceph_daemon", "mon.a")]),
        ("ceph_osd_up", 1.0, &[("ceph_daemon", "osd.0")]),
        ("ceph_osd_in", 1.0, &[("ceph_daemon", "osd.0")]),
        ("ceph_osd_up", 0.0, &[("ceph_daemon", "osd.1")]),
        ("ceph_osd_in", 1.0, &[("ceph_daemon", "osd.1")]),
    ],
    &[
        ("ceph_osd_up", 1.0, &[("ceph_daemon", "osd.2")]),
        ("ceph_osd_in", 0.0, &[("ceph_daemon", "osd.2")]),
        (
            "ceph_pool_metadata",
            1.0,
            &[("pool_id", "1"), ("name", "rbd")],
        ),
        (
            "ceph_pool_metadata",
            1.0,
            &[("pool_id", "2"), ("name", "cephfs")],
        ),
    ],
];

#[tokio::test]
async fn a_scrape_that_comes_in_several_requests_is_counted_whole_in_any_order() -> TestResult {
    for order in [[0, 1], [1, 0]] {
        let h = ou_testkit::or_skip!(harness().await?);
        for part in order {
            h.scrape(&CLUSTER, PARTS[part]).await?;
        }
        says(
            &h.row(COUNTS).await?,
            &json!({"monCount": 1, "osdCount": 3, "osdUpCount": 2, "osdInCount": 2, "poolCount": 2}),
        );
    }
    Ok(())
}
