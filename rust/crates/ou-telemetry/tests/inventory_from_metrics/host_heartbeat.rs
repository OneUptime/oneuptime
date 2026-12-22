//! A host's row is written through its heartbeat, as Node's `HostService.updateLastSeen`
//! wrote it (#14649): seen alive, with what its metrics batch says of it - its process count
//! and its readings among them - at most about once a minute across every ingest process,
//! however many batches name the host.

use crate::harness::{harness, says, Reading, TestResult};
use serde_json::{json, Value};

const HOST: &[(&str, &str)] = &[
    ("host.name", "web-heartbeat-1"),
    ("os.type", "linux"),
    ("host.arch", "amd64"),
];

/// A hostmetrics scrape: its 15-minute load and how many processes run.
fn scrape(load: f64, processes: f64) -> [Reading<'static>; 2] {
    [
        ("system.cpu.load_average.15m", load, &[]),
        ("system.processes.count", processes, &[]),
    ]
}

const HOST_ROW: &str = r#"SELECT "_id"::text AS id, "osType", "hostArch", "processCount",
       "latestLoadAverage15m"::float8 AS load, "otelCollectorStatus",
       "lastSeenAt", "readingsUpdatedAt"
    FROM "Host" WHERE "projectId" = $1 AND "hostIdentifier" = 'web-heartbeat-1'"#;

#[tokio::test]
async fn a_host_s_row_is_written_at_most_once_a_window_however_many_batches_name_it() -> TestResult
{
    let h = ou_testkit::or_skip!(harness().await?);

    h.scrape(HOST, &scrape(1.5, 120.0)).await?;
    let first = h.row(HOST_ROW).await?;
    says(
        &first,
        &json!({
            "osType": "linux",
            "hostArch": "amd64",
            "processCount": 120,
            "load": 1.5,
            "otelCollectorStatus": "connected",
        }),
    );
    assert!(first["readingsUpdatedAt"].is_string(), "{first}");
    let id = first["id"].as_str().unwrap_or_default().to_string();

    // The next batches of the window write nothing: the host was seen and its batch written
    // a moment ago. Nor do another process's, which remembers no write of its own (its
    // heartbeats' memo is empty) and is held by the gates every process shares in Valkey.
    h.scrape(HOST, &scrape(3.0, 130.0)).await?;
    ou_telemetry::inventory::heartbeat::clear_memo();
    h.scrape(HOST, &scrape(4.0, 140.0)).await?;
    // Not even a fact that changed: what a batch says is written once a window.
    h.scrape(
        &[HOST[0], HOST[1], ("host.arch", "arm64")],
        &scrape(4.5, 145.0),
    )
    .await?;
    let held: Value = h.row(HOST_ROW).await?;
    for column in [
        "processCount",
        "load",
        "hostArch",
        "lastSeenAt",
        "readingsUpdatedAt",
    ] {
        assert_eq!(held[column], first[column], "{column}: {held}");
    }

    // Once the window has passed, the next batch is written, with all it says.
    h.open_gates("host-last-seen", &id).await;
    h.scrape(
        &[HOST[0], HOST[1], ("host.arch", "arm64")],
        &scrape(5.0, 150.0),
    )
    .await?;
    let next = h.row(HOST_ROW).await?;
    says(
        &next,
        &json!({ "hostArch": "arm64", "processCount": 150, "load": 5 }),
    );
    for column in ["lastSeenAt", "readingsUpdatedAt"] {
        assert!(
            next[column].as_str() > first[column].as_str(),
            "{column}: {first} then {next}"
        );
    }
    Ok(())
}
