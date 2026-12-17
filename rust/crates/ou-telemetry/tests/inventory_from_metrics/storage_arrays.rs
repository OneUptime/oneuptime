//! `StorageArrayResource` and the array's own row, from a storage exporter's series. What
//! each vendor's series say is checked where they are read.

use crate::harness::{harness, says, text, TestResult};
use serde_json::json;

const ARRAY: [(&str, &str); 3] = [
    ("storage.array.name", "fa-prod-01"),
    ("storage.system", "purefa"),
    ("oneuptime.agent.version", "18.8.0"),
];

#[tokio::test]
async fn an_array_s_objects_are_listed_and_counted_by_endpoint() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    let volume = [("name", "vol1")];
    // Each endpoint is scraped by itself, the array's own first.
    h.scrape(
        &ARRAY,
        &[
            (
                "purefa_info",
                1.0,
                &[
                    ("array_name", "FA-01"),
                    ("version", "6.4.10"),
                    ("os", "Purity//FA"),
                    ("scrape_endpoint", "array"),
                ],
            ),
            (
                "purefa_array_space_bytes",
                10_485_760.0,
                &[("space", "capacity")],
            ),
            (
                "purefa_array_space_bytes",
                7_340_032.0,
                &[("space", "empty")],
            ),
            (
                "purefa_hw_component_status",
                1.0,
                &[("component_name", "CT0"), ("component_status", "critical")],
            ),
        ],
    )
    .await?;
    h.scrape(
        &ARRAY,
        &[
            ("purefa_info", 1.0, &[("scrape_endpoint", "volumes")]),
            (
                "purefa_volume_space_bytes",
                4096.0,
                &[volume[0], ("space", "total_provisioned")],
            ),
            (
                "purefa_volume_performance_latency_usec",
                250.5,
                &[volume[0], ("dimension", "usec_per_read_op")],
            ),
            (
                "purefa_volume_space_bytes",
                1.0,
                &[("name", "vol2"), ("space", "total_physical")],
            ),
        ],
    )
    .await?;
    let connected = |volume: &'static str| [("host", "esx-1"), ("volume", volume)];
    h.scrape(
        &ARRAY,
        &[
            ("purefa_info", 1.0, &[("scrape_endpoint", "hosts")]),
            ("purefa_host_connections_info", 1.0, &connected("vol1")),
        ],
    )
    .await?;

    let array_sql = r#"SELECT "name", "storageSystem", "reportedName", "osName", "osVersion",
          "otelCollectorStatus", "capacityBytes", "usedBytes", "capacityUsedPercent"::float8,
          "volumeCount", "hostCount", "hardwareComponentCount", "unhealthyHardwareCount",
          "openAlertCount", "healthStatus", "countsByKind", "agentVersion"
        FROM "StorageArray" WHERE "projectId" = $1"#;
    says(
        &h.row(array_sql).await?,
        &json!({
            "name": "fa-prod-01", "storageSystem": "purestorage.flasharray",
            "reportedName": "FA-01", "osName": "Purity//FA", "osVersion": "6.4.10",
            "otelCollectorStatus": "connected", "capacityBytes": 10_485_760,
            "usedBytes": 3_145_728, "capacityUsedPercent": 30.0, "volumeCount": 2, "hostCount": 1,
            "hardwareComponentCount": 1, "unhealthyHardwareCount": 1, "openAlertCount": 0,
            "healthStatus": 2, "agentVersion": "18.8.0",
            "countsByKind": {"Hardware": 1, "Host": 1, "Volume": 2},
        }),
    );
    let resources = r#"SELECT "kind", "externalId", "name", "status", "capacityBytes",
          "readLatencyUsec"::float8, "connectionCount", "metricsUpdatedAt" IS NOT NULL AS "measured"
        FROM "StorageArrayResource" WHERE "projectId" = $1 ORDER BY "kind", "externalId""#;
    let rows = h.rows(resources).await?;
    assert_eq!(
        rows.iter()
            .map(|row| (text(row, "kind"), text(row, "externalId")))
            .collect::<Vec<_>>(),
        [
            ("Hardware", "CT0"),
            ("Host", "esx-1"),
            ("Volume", "vol1"),
            ("Volume", "vol2"),
        ]
    );
    says(&rows[0], &json!({"status": "critical", "measured": false}));
    says(&rows[1], &json!({"connectionCount": 1}));
    says(
        &rows[2],
        &json!({
            "capacityBytes": 4096, "readLatencyUsec": 250.5, "connectionCount": 1,
            "measured": true,
        }),
    );
    // No host is connected to it.
    says(&rows[3], &json!({"connectionCount": 0}));

    // The host is given the other volume instead.
    h.restart()?;
    h.scrape(
        &ARRAY,
        &[
            ("purefa_info", 1.0, &[("scrape_endpoint", "hosts")]),
            ("purefa_host_connections_info", 1.0, &connected("vol2")),
        ],
    )
    .await?;
    let rows = h.rows(resources).await?;
    says(
        &rows[2],
        &json!({"connectionCount": 0, "capacityBytes": 4096}),
    );
    says(&rows[3], &json!({"connectionCount": 1}));
    Ok(())
}

#[tokio::test]
async fn an_array_nothing_here_reads_is_listed_by_what_it_calls_itself() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.scrape(
        &[
            ("storage.array.name", "acme-1"),
            ("storage.system", "Acme.Box"),
        ],
        &[("acme_pool_bytes", 1.0, &[])],
    )
    .await?;
    says(
        &h.row(
            r#"SELECT "storageSystem", "volumeCount" FROM "StorageArray" WHERE "projectId" = $1"#,
        )
        .await?,
        &json!({"storageSystem": "acme.box", "volumeCount": 0}),
    );
    assert_eq!(h.count("StorageArrayResource").await?, 0);
    Ok(())
}
