//! The tools that read the infrastructure a project watches: which resources there are, the
//! telemetry of one of them, and the containers of a Docker or Podman host - as far as the caller
//! may read them, and never another resource's telemetry in their place.

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::harness::{
    ch_time, insert, insert_row, iso, lines, mcp, metric_point, record, seed, TestResult,
    DASHBOARD, PROJECT_A, PROJECT_B, STOREFRONT_LABEL,
};

type Made = Result<String, Box<dyn std::error::Error>>;

/// Makes a record of `project` in `table`: its ID.
pub(crate) async fn make(pool: &PgPool, table: &str, project: &str, fields: Value) -> Made {
    let row = record(project, fields);
    let id = row["_id"].as_str().unwrap_or_default().to_owned();
    insert_row(pool, table, row).await?;
    Ok(id)
}

/// Puts the label `storefront` on a record, by the join table of its kind.
async fn label(pool: &PgPool, join_table: &str, key: &str, id: &str) -> TestResult {
    let sql = format!(
        "INSERT INTO \"{join_table}\" (\"{key}\", \"labelId\") VALUES ('{id}', '{STOREFRONT_LABEL}')"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// What the rows of an answer say of `field`, in order.
fn field<'a>(rows: &'a [String], field: &str) -> Vec<&'a str> {
    rows.iter()
        .filter_map(|row| {
            row.split(" | ")
                .find_map(|part| part.strip_prefix(field)?.strip_prefix('='))
        })
        .collect()
}

/// The rows of an answer that are rows: not the words after them.
fn rows_of(answer: &Value) -> Vec<String> {
    lines(answer)
        .into_iter()
        .filter(|line| line.contains('='))
        .collect()
}

/// A data point of `metric` that a host whose telemetry names it `host` sent `at`: told from the
/// rest by that name alone, as an agent's is.
pub(crate) fn host_point(
    host: &str,
    metric: &str,
    at: DateTime<Utc>,
    value: f64,
    more: Value,
) -> Value {
    let mut attributes = json!({ "resource.host.name": host });
    if let (Some(attributes), Some(more)) = (attributes.as_object_mut(), more.as_object()) {
        attributes.extend(more.clone());
    }
    let agent = Uuid::new_v4().to_string();
    metric_point(PROJECT_A, &agent, metric, at, value, attributes)
}

/// A log line a host whose telemetry names it `host` sent `at`.
fn host_log(project: &str, host: &str, at: DateTime<Utc>, severity: &str, body: &str) -> Value {
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project,
        "primaryEntityId": Uuid::new_v4().to_string(),
        "primaryEntityType": "OpenTelemetry",
        "time": ch_time(at),
        "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
        "severityText": severity,
        "severityNumber": if severity == "ERROR" { 17 } else { 9 },
        "body": body,
        "traceId": "",
        "attributes": { "resource.host.name": host },
        "attributeKeys": ["resource.host.name"],
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": ch_time(at),
    })
}

#[tokio::test]
async fn the_infrastructure_is_listed_as_far_as_the_caller_reads_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let now = Utc::now();
    let host = |name: &str, more: Value| {
        let mut fields = json!({
            "name": name, "hostIdentifier": name, "cpuCores": 8, "processCount": 120,
            "lastSeenAt": iso(now - Duration::minutes(3)), "otelCollectorStatus": "connected",
        });
        if let (Some(fields), Some(more)) = (fields.as_object_mut(), more.as_object()) {
            fields.extend(more.clone());
        }
        fields
    };
    let till = make(&pool, "Host", PROJECT_A, host("till-1", json!({}))).await?;
    label(&pool, "HostLabel", "hostId", &till).await?;
    make(&pool, "Host", PROJECT_A, host("vault-1", json!({}))).await?;
    make(
        &pool,
        "Host",
        PROJECT_A,
        host("retired-1", json!({ "isArchived": true })),
    )
    .await?;
    make(&pool, "Host", PROJECT_B, host("theirs-1", json!({}))).await?;
    // A network device holds the credentials it is polled with, which are never read.
    make(
        &pool,
        "NetworkDevice",
        PROJECT_A,
        json!({ "name": "core-switch", "hostname": "10.0.0.1", "snmpCommunityString": "s3cret-community" }),
    )
    .await?;
    let mcp = mcp(&pool, client, "")?;
    let member = &mcp.keys.member_a;

    let hosts = mcp
        .read(
            member,
            "query_telemetry_resources",
            json!({ "resourceType": "Host" }),
        )
        .await?;
    let rows = rows_of(&hosts);
    assert_eq!(field(&rows, "name"), ["till-1", "vault-1"], "{hosts}");
    assert_eq!(field(&rows, "resourceId")[0], till);
    assert_eq!(field(&rows, "cpuCores"), ["8", "8"]);
    assert_eq!(hosts["citation"]["label"], json!("Hosts"));
    assert_eq!(
        hosts["citation"]["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/host"))
    );

    let every = mcp
        .read(
            member,
            "query_telemetry_resources",
            json!({ "resourceType": "Host", "includeArchived": true }),
        )
        .await?;
    assert_eq!(
        field(&rows_of(&every), "name"),
        ["retired-1", "till-1", "vault-1"]
    );
    let one = mcp
        .read(
            member,
            "query_telemetry_resources",
            json!({ "resourceType": "Host", "resourceId": till }),
        )
        .await?;
    assert_eq!(field(&rows_of(&one), "name"), ["till-1"]);
    let searched = mcp
        .read(
            member,
            "query_telemetry_resources",
            json!({ "resourceType": "Host", "search": "vault" }),
        )
        .await?;
    assert_eq!(field(&rows_of(&searched), "name"), ["vault-1"]);

    // A member for one label reads the hosts that carry it.
    let labelled = mcp
        .read(
            &mcp.keys.storefront_member_a,
            "query_telemetry_resources",
            json!({ "resourceType": "Host" }),
        )
        .await?;
    assert_eq!(field(&rows_of(&labelled), "name"), ["till-1"]);
    // Another project's member reads that project's.
    let theirs = mcp
        .read(
            &mcp.keys.member_b,
            "query_telemetry_resources",
            json!({ "resourceType": "Host" }),
        )
        .await?;
    assert_eq!(field(&rows_of(&theirs), "name"), ["theirs-1"]);

    let devices = mcp
        .read(
            member,
            "query_telemetry_resources",
            json!({ "resourceType": "NetworkDevice" }),
        )
        .await?;
    assert_eq!(field(&rows_of(&devices), "name"), ["core-switch"]);
    assert!(
        !devices.to_string().contains("s3cret-community"),
        "{devices}"
    );

    for (key, arguments, wanted) in [
        (
            &mcp.keys.incidents_a,
            json!({ "resourceType": "Host" }),
            (403, "Permission denied for tool: query_telemetry_resources".to_owned()),
        ),
        (
            member,
            json!({ "resourceType": "Printer" }),
            (400, "resourceType must be one of Host, DockerHost, PodmanHost, KubernetesCluster, DockerSwarmCluster, ProxmoxCluster, OpenStackCloud, VMwareVCenter, XcpNgPool, CephCluster, StorageArray, ServerlessFunction, CloudResource, IoTFleet, NetworkDevice, DatabaseServer.".to_owned()),
        ),
        (
            member,
            json!({ "resourceType": "Host", "resourceId": "till-1" }),
            (400, "resourceId must be a valid OneUptime UUID. Resolve names with query_telemetry_resources.".to_owned()),
        ),
    ] {
        assert_eq!(
            mcp.refusal(key, "query_telemetry_resources", arguments).await?,
            wanted
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_resources_telemetry_is_its_own_and_no_one_elses() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let now = DateTime::<Utc>::from_timestamp(Utc::now().timestamp(), 0).ok_or("now")?;
    let till = make(
        &pool,
        "Host",
        PROJECT_A,
        json!({ "name": "till-1", "hostIdentifier": "till-1" }),
    )
    .await?;
    let vault = make(
        &pool,
        "Host",
        PROJECT_A,
        json!({ "name": "vault-1", "hostIdentifier": "vault-1" }),
    )
    .await?;
    // A host whose agent has not reported yet has no identifier its telemetry carries.
    let unnamed = make(
        &pool,
        "Host",
        PROJECT_A,
        json!({ "name": "new-1", "hostIdentifier": "" }),
    )
    .await?;
    let theirs = make(
        &pool,
        "Host",
        PROJECT_B,
        json!({ "name": "till-1", "hostIdentifier": "till-1" }),
    )
    .await?;
    let mut points = Vec::new();
    for minutes in 1..=10 {
        let at = now - Duration::minutes(minutes);
        points.push(host_point(
            "till-1",
            "system.cpu.utilization",
            at,
            0.5,
            json!({ "cpu": "0", "state": "user" }),
        ));
        points.push(host_point(
            "till-1",
            "system.memory.usage",
            at,
            1024.0,
            json!({}),
        ));
        let uptime = 3600.0 - 60.0 * minutes as f64;
        points.push(host_point("till-1", "system.uptime", at, uptime, json!({})));
        points.push(host_point(
            "vault-1",
            "system.cpu.utilization",
            at,
            0.9,
            json!({ "cpu": "0" }),
        ));
        points.push(host_point("vault-1", "vault.seals", at, 1.0, json!({})));
    }
    insert(&client, "MetricItemV3", &points).await?;
    let mut logs = Vec::new();
    for minutes in 1..=6 {
        let at = now - Duration::minutes(minutes);
        logs.push(host_log(PROJECT_A, "till-1", at, "ERROR", "disk full"));
        logs.push(host_log(PROJECT_A, "vault-1", at, "INFO", "sealed"));
        logs.push(host_log(PROJECT_B, "till-1", at, "ERROR", "theirs"));
    }
    insert(&client, "LogItemV3", &logs).await?;
    let mcp = mcp(&pool, client, "")?;
    let member = &mcp.keys.member_a;
    let window = json!({ "startTime": iso(now - Duration::hours(1)), "endTime": iso(now) });
    let ask = |id: &str, more: Value| {
        let mut arguments = json!({ "resourceType": "Host", "resourceId": id });
        for value in [&window, &more] {
            if let (Some(arguments), Some(value)) = (arguments.as_object_mut(), value.as_object()) {
                arguments.extend(value.clone());
            }
        }
        arguments
    };

    // The metrics a host reported, and not another's.
    let names = mcp
        .read(
            member,
            "query_resource_telemetry",
            ask(&till, json!({ "signal": "metrics" })),
        )
        .await?;
    let rows = rows_of(&names);
    assert_eq!(
        field(&rows, "metricName"),
        [
            "system.cpu.utilization",
            "system.memory.usage",
            "system.uptime"
        ],
        "{names}"
    );
    assert_eq!(field(&rows, "observationCount"), ["10", "10", "10"]);
    assert_eq!(
        names["citation"]["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/host/{till}"))
    );

    // One of them, over the whole window: the host's own values.
    let uptime = mcp
        .read(
            member,
            "query_resource_telemetry",
            ask(
                &till,
                json!({ "signal": "metrics", "metricName": "system.uptime", "mode": "summary", "aggregationType": "Max" }),
            ),
        )
        .await?;
    let rows = rows_of(&uptime);
    assert_eq!(field(&rows, "value"), ["3540"], "{uptime}");
    assert_eq!(field(&rows, "observationCount"), ["10"], "{uptime}");

    // A host's CPU is reported once per state, so it is read one series per state.
    let cpu = mcp
        .read(
            member,
            "query_resource_telemetry",
            ask(
                &till,
                json!({ "signal": "metrics", "metricName": "system.cpu.utilization", "mode": "summary", "aggregationType": "Max" }),
            ),
        )
        .await?;
    let rows = rows_of(&cpu);
    assert_eq!(field(&rows, "series"), ["state=user"], "{cpu}");
    assert_eq!(field(&rows, "value"), ["0.5"], "{cpu}");
    assert!(
        cpu.to_string().contains("read one series per state"),
        "{cpu}"
    );

    // Its logs, counted by severity: the host's own, of its own project.
    let volume = mcp
        .read(
            member,
            "query_resource_telemetry",
            ask(&till, json!({ "signal": "logs" })),
        )
        .await?;
    let severities = field(&rows_of(&volume), "severities").join(" ");
    assert!(severities.contains("ERROR"), "{volume}");
    assert!(!severities.contains("INFO"), "{volume}");
    let counted: u64 = rows_of(&volume)
        .iter()
        .filter_map(|row| row.split("\"count\":").nth(1))
        .filter_map(|rest| {
            rest.split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<u64>()
                .ok()
        })
        .sum();
    assert_eq!(counted, 6, "{volume}");

    // A filter narrows a resource's telemetry, and never points it at another's: naming another
    // host reads nothing.
    let narrowed = mcp
        .read(
            member,
            "query_resource_telemetry",
            ask(
                &till,
                json!({ "signal": "metrics", "attributes": { "resource.host.name": "vault-1" } }),
            ),
        )
        .await?;
    assert!(
        field(&rows_of(&narrowed), "metricName").is_empty(),
        "{narrowed}"
    );

    for (id, arguments, wanted) in [
        // Another project's host is not found, and nothing of it is read.
        (
            theirs.as_str(),
            json!({ "signal": "logs" }),
            "Resource not found or you do not have access to it.",
        ),
        (
            unnamed.as_str(),
            json!({ "signal": "metrics" }),
            "This resource has no telemetry identifier yet; its telemetry cannot be scoped safely.",
        ),
        (
            vault.as_str(),
            json!({ "signal": "profiles" }),
            "signal must be metrics, logs or traces.",
        ),
    ] {
        let (status, words) = mcp
            .refusal(member, "query_resource_telemetry", ask(id, arguments))
            .await?;
        assert_eq!((status, words.as_str()), (400, wanted));
    }
    // Whoever may read hosts but not their logs reads none of them.
    let (status, words) = mcp
        .refusal(
            &mcp.keys.blocked_from_logs_a,
            "query_resource_telemetry",
            ask(&till, json!({ "signal": "logs" })),
        )
        .await?;
    assert_eq!(
        (status, words.as_str()),
        (403, "Permission denied for tool: query_resource_telemetry")
    );
    Ok(())
}

#[tokio::test]
async fn a_hosts_containers_are_listed_those_that_stopped_first() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let now = DateTime::<Utc>::from_timestamp(Utc::now().timestamp(), 0).ok_or("now")?;
    let docker = make(
        &pool,
        "DockerHost",
        PROJECT_A,
        json!({ "name": "builder", "hostIdentifier": "builder" }),
    )
    .await?;
    let container = |name: &str, minutes: i64, cpu: f64| {
        host_point(
            "builder",
            "container.cpu.utilization",
            now - Duration::minutes(minutes),
            cpu,
            json!({
                "resource.container.runtime": "docker",
                "resource.container.name": name,
                "resource.container.image.name": format!("{name}:latest"),
            }),
        )
    };
    let mut points = Vec::new();
    for minutes in 1..=30 {
        points.push(container("api", minutes, 80.0));
        points.push(container("worker", minutes, 5.0));
        // It stopped reporting ten minutes ago, while the others go on.
        if minutes > 10 {
            points.push(container("cron", minutes, 20.0));
        }
    }
    insert(&client, "MetricItemV3", &points).await?;
    let mcp = mcp(&pool, client, "")?;
    let member = &mcp.keys.member_a;
    let arguments = json!({
        "resourceType": "DockerHost", "resourceId": docker,
        "startTime": iso(now - Duration::hours(1)), "endTime": iso(now),
    });
    let listed = mcp
        .read(member, "query_containers", arguments.clone())
        .await?;
    let rows = rows_of(&listed);
    let names = field(&rows, "container");
    assert_eq!(names.first(), Some(&"cron"), "{listed}");
    let busiest: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| *name != "cron")
        .collect();
    assert_eq!(busiest, ["api", "worker"], "{listed}");

    // A Docker host's telemetry is its Docker metrics, whatever a filter says.
    let (status, words) = mcp
        .refusal(
            member,
            "query_resource_telemetry",
            json!({
                "resourceType": "DockerHost", "resourceId": docker, "signal": "metrics",
                "attributes": { "resource.container.runtime": "podman" },
            }),
        )
        .await?;
    assert_eq!(
        (status, words.as_str()),
        (400, "resource.container.runtime is part of this resource's scope (docker) and cannot be filtered to another value.")
    );

    let (status, words) = mcp
        .refusal(
            member,
            "query_containers",
            json!({ "resourceType": "Host", "resourceId": docker }),
        )
        .await?;
    assert_eq!(
        (status, words.as_str()),
        (400, "resourceType must be DockerHost or PodmanHost: only a Docker or Podman host reports its containers.")
    );
    Ok(())
}
