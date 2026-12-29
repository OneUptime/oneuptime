//! A host's row is written through its heartbeat, as Node's `HostService.updateLastSeen`
//! wrote it (#14649): seen alive, with what its metrics batch says of it - its process count
//! and its readings among them - at most about once a minute across every ingest process,
//! however many batches name the host.

use crate::harness::{attributes, nanos, on_each_server, says, Harness, Reading, TestResult};
use chrono::Utc;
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
async fn what_a_batch_reads_of_a_host_is_on_its_row_and_a_full_disk_needs_attention() -> TestResult
{
    on_each_server(what_a_batch_reads_of_a_host).await
}

async fn what_a_batch_reads_of_a_host(h: Harness) -> TestResult {
    let now = Utc::now();
    let gauge = |name: &str, points: &[(f64, &[(&str, &str)])]| {
        let points: Vec<Value> = points
            .iter()
            .map(|(value, labels)| {
                json!({
                    "timeUnixNano": nanos(now), "asDouble": value,
                    "attributes": attributes(labels),
                })
            })
            .collect();
        json!({ "name": name, "gauge": { "dataPoints": points } })
    };
    let of = |resource: &[(&str, &str)], metrics: Vec<Value>| {
        json!({
            "resource": { "attributes": attributes(resource) },
            "scopeMetrics": [{ "scope": { "name": "hostmetrics" }, "metrics": metrics }],
        })
    };
    let the_host = of(
        HOST,
        vec![
            gauge(
                "system.cpu.utilization",
                &[
                    (0.25, &[("cpu", "cpu0"), ("state", "user")]),
                    (0.125, &[("cpu", "cpu0"), ("state", "system")]),
                    (0.75, &[("cpu", "cpu1"), ("state", "user")]),
                    (0.125, &[("cpu", "cpu1"), ("state", "system")]),
                ],
            ),
            gauge("system.cpu.logical.count", &[(2.0, &[])]),
            gauge(
                "system.memory.usage",
                &[(3e9, &[("state", "used")]), (1e9, &[("state", "free")])],
            ),
            gauge(
                "system.filesystem.usage",
                &[
                    (97.0, &[("mountpoint", "/var"), ("state", "used")]),
                    (3.0, &[("mountpoint", "/var"), ("state", "free")]),
                ],
            ),
            gauge("system.uptime", &[(3600.0, &[])]),
        ],
    );
    let its_unit: Vec<(&str, &str)> = HOST
        .iter()
        .copied()
        .chain([("systemd.unit.name", "backup.service")])
        .collect();
    let failed = gauge(
        "systemd.unit.state",
        &[(1.0, &[("systemd.unit.active_state", "failed")])],
    );
    h.metrics(vec![the_host, of(&its_unit, vec![failed])])
        .await?;

    // Among the hosts that need attention: more than 85% of a file system is in use.
    let row = h
        .row(
            r#"SELECT "latestCpuPercent"::float8 AS cpu, "latestMemoryPercent"::float8 AS memory,
                   "latestDiskPercent"::float8 AS disk, "latestDiskMountpoint" AS mount,
                   "totalMemoryBytes"::bigint AS bytes, "failedSystemdUnitCount" AS failed,
                   "failedSystemdUnits" AS units, "cpuCores",
                   ABS(EXTRACT(EPOCH FROM NOW() - "bootedAt") - 3600) < 60 AS "bootedAnHourAgo",
                   "readingsUpdatedAt" > NOW() - INTERVAL '1 minute' AS "isFresh"
                FROM "Host" WHERE "projectId" = $1 AND "latestDiskPercent" > 85"#,
        )
        .await?;
    says(
        &row,
        &json!({
            "cpu": 62.5, "memory": 75, "disk": 97, "mount": "/var", "bytes": 4_000_000_000_u64,
            "failed": 1, "units": ["backup.service"], "cpuCores": 2, "bootedAnHourAgo": true,
            "isFresh": true,
        }),
    );
    Ok(())
}

#[tokio::test]
async fn a_host_s_row_is_written_at_most_once_a_window_however_many_batches_name_it() -> TestResult
{
    on_each_server(a_host_s_row_within_a_window).await
}

async fn a_host_s_row_within_a_window(h: Harness) -> TestResult {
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
    // heartbeats' memo is empty) and is held by the gates in the server's cache.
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
    let gate_ns = ou_telemetry::inventory::heartbeat::HOST.namespace_for_columns(&[
        "osType",
        "hostArch",
        "processCount",
        "latestLoadAverage15m",
        "readingsUpdatedAt",
    ]);
    h.open_gates(&gate_ns, &id).await;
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

/// REGRESSION (#21766): A collector that sends system.* metrics and systemd.unit.state in two
/// separate requests back-to-back must not have the second request dropped by the first request's
/// throttle window — in either arrival order.
#[tokio::test]
async fn split_system_and_systemd_requests_are_both_written_without_dropping_either() -> TestResult
{
    on_each_server(split_system_and_systemd_requests).await
}

async fn split_system_and_systemd_requests(h: Harness) -> TestResult {
    let now = Utc::now();
    let gauge = |name: &str, points: &[(f64, &[(&str, &str)])]| {
        let points: Vec<Value> = points
            .iter()
            .map(|(value, labels)| {
                json!({
                    "timeUnixNano": nanos(now), "asDouble": value,
                    "attributes": attributes(labels),
                })
            })
            .collect();
        json!({ "name": name, "gauge": { "dataPoints": points } })
    };
    let of = |resource: &[(&str, &str)], metrics: Vec<Value>| {
        json!({
            "resource": { "attributes": attributes(resource) },
            "scopeMetrics": [{ "scope": { "name": "hostmetrics" }, "metrics": metrics }],
        })
    };

    // Host A: system metrics arrive first, systemd.unit.state arrives immediately after.
    let host_a: &[(&str, &str)] = &[
        ("host.name", "web-split-sys-first"),
        ("os.type", "linux"),
        ("host.arch", "amd64"),
    ];
    let sys_a = of(
        host_a,
        vec![
            gauge(
                "system.cpu.utilization",
                &[(0.42, &[("cpu", "cpu0"), ("state", "user")])],
            ),
            gauge(
                "system.memory.usage",
                &[(2e9, &[("state", "used")]), (2e9, &[("state", "free")])],
            ),
        ],
    );
    let unit_a_attrs: Vec<(&str, &str)> = host_a
        .iter()
        .copied()
        .chain([("systemd.unit.name", "nginx.service")])
        .collect();
    let unit_a = of(
        &unit_a_attrs,
        vec![gauge(
            "systemd.unit.state",
            &[(1.0, &[("systemd.unit.active_state", "failed")])],
        )],
    );
    h.metrics(vec![sys_a]).await?;
    h.metrics(vec![unit_a]).await?;

    let row_a = h
        .row(
            r#"SELECT "latestCpuPercent"::float8 AS cpu, "latestMemoryPercent"::float8 AS memory,
                      "failedSystemdUnitCount" AS failed, "failedSystemdUnits" AS units
               FROM "Host" WHERE "projectId" = $1 AND "hostIdentifier" = 'web-split-sys-first'"#,
        )
        .await?;
    says(
        &row_a,
        &json!({ "cpu": 42, "memory": 50, "failed": 1, "units": ["nginx.service"] }),
    );

    // Host B: systemd.unit.state arrives first, system metrics arrive immediately after.
    let host_b: &[(&str, &str)] = &[
        ("host.name", "web-split-unit-first"),
        ("os.type", "linux"),
        ("host.arch", "amd64"),
    ];
    let unit_b_attrs: Vec<(&str, &str)> = host_b
        .iter()
        .copied()
        .chain([("systemd.unit.name", "postgres.service")])
        .collect();
    let unit_b = of(
        &unit_b_attrs,
        vec![gauge(
            "systemd.unit.state",
            &[(1.0, &[("systemd.unit.active_state", "failed")])],
        )],
    );
    let sys_b = of(
        host_b,
        vec![
            gauge(
                "system.cpu.utilization",
                &[(0.28, &[("cpu", "cpu0"), ("state", "user")])],
            ),
            gauge(
                "system.memory.usage",
                &[(3e9, &[("state", "used")]), (1e9, &[("state", "free")])],
            ),
        ],
    );
    h.metrics(vec![unit_b]).await?;
    h.metrics(vec![sys_b]).await?;

    let row_b = h
        .row(
            r#"SELECT "latestCpuPercent"::float8 AS cpu, "latestMemoryPercent"::float8 AS memory,
                      "failedSystemdUnitCount" AS failed, "failedSystemdUnits" AS units
               FROM "Host" WHERE "projectId" = $1 AND "hostIdentifier" = 'web-split-unit-first'"#,
        )
        .await?;
    says(
        &row_b,
        &json!({ "cpu": 28, "memory": 75, "failed": 1, "units": ["postgres.service"] }),
    );
    Ok(())
}
