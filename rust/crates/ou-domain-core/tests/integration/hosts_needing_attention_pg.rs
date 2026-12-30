//! The hosts the card above the Hosts list is about: who is past which line, the worst of each
//! first, and what the card is told of them (Node's `HostNeedsAttentionPostgres.test.ts`).

use super::r3_t2_network_ai_pg::{
    build_harness, post_user, register_user, seed_label, seed_project,
};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::UserPermission;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A host of `project` that reports and has nothing wrong with it, but for what `differs` says.
fn host(project: Uuid, name: &str, differs: &Value) -> Value {
    let id = Uuid::new_v4();
    let mut host = json!({
        "_id": id,
        "version": 1,
        "projectId": project,
        "name": name,
        "slug": id.simple().to_string(),
        "hostIdentifier": format!("{name}.example.com"),
        "isArchived": false,
        "createdAt": "2026-11-01T08:00:00Z",
        "osType": "linux",
        "otelCollectorStatus": "connected",
        "lastSeenAt": "2026-12-01T11:59:00Z",
        "readingsUpdatedAt": "2026-12-01T11:59:00Z",
        "cpuCores": 4,
        "latestCpuPercent": 35,
        "latestMemoryPercent": 40,
        "latestSwapPercent": 0,
        "latestDiskPercent": 50,
        "latestDiskMountpoint": "/",
        "latestInodesPercent": 10,
        "latestInodesMountpoint": "/",
        "latestLoadAverage15m": 1,
        "failedSystemdUnitCount": 0,
        "failedSystemdUnits": [],
        "collectorInstanceUid": null,
        "collectorRegisteredAt": null,
        "collectorConfigStatus": null,
        "isCollectorHealthy": null,
    });
    for (column, value) in differs.as_object().into_iter().flatten() {
        host[column.as_str()] = value.clone();
    }
    host
}

async fn store(pool: &PgPool, hosts: &[Value]) -> TestResult {
    let columns = hosts[0].as_object().ok_or("a host")?.keys();
    let columns: Vec<String> = columns.map(|column| format!(r#""{column}""#)).collect();
    let columns = columns.join(", ");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Host" ({columns})
           SELECT {columns} FROM jsonb_populate_recordset(NULL::"Host", $1)"#
    )))
    .bind(json!(hosts))
    .execute(pool)
    .await?;
    Ok(())
}

fn names(answer: &Value) -> Vec<&str> {
    let hosts = answer["hosts"].as_array().into_iter().flatten();
    hosts.filter_map(|host| host["name"].as_str()).collect()
}

/// A host for each line, and every one of them is on the card with what it says why by: its
/// readings as numbers, the units by their names, the moments as a list of hosts writes them.
#[tokio::test]
async fn a_host_past_any_line_is_on_the_card_with_its_readings() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Fleet").await?;
    let elsewhere = seed_project(&pool, "Another fleet").await?;
    let harness = build_harness(pool.clone(), project).await?;
    let person = register_user(
        &harness.resolver,
        project,
        Uuid::new_v4(),
        vec![UserPermission::allow("Viewer")],
    )?;
    let here = |name: &str, differs: Value| host(project, name, &differs);
    store(
        &pool,
        &[
            here("healthy", json!({})),
            here("busy", json!({ "latestCpuPercent": 100 })),
            here(
                "many-cores",
                json!({ "cpuCores": 32, "latestLoadAverage15m": 30 }),
            ),
            here("at-the-line", json!({ "latestLoadAverage15m": 8 })),
            here(
                "cores-unknown",
                json!({ "cpuCores": null, "latestLoadAverage15m": 50 }),
            ),
            here(
                "archived",
                json!({ "isArchived": true, "latestDiskPercent": 99 }),
            ),
            host(elsewhere, "elsewhere", &json!({ "latestDiskPercent": 99 })),
            here(
                "gone",
                json!({
                    "otelCollectorStatus": "disconnected",
                    "lastSeenAt": "2026-12-01T09:00:00Z",
                }),
            ),
            here(
                "never-reported",
                json!({
                    "otelCollectorStatus": null,
                    "lastSeenAt": null,
                    "readingsUpdatedAt": null,
                    "collectorInstanceUid": "abc",
                    "collectorRegisteredAt": "2026-12-01T11:00:00Z",
                }),
            ),
            here(
                "disk",
                json!({ "latestDiskPercent": 96.5, "latestDiskMountpoint": "/var" }),
            ),
            here("inodes", json!({ "latestInodesPercent": 90 })),
            here("memory", json!({ "latestMemoryPercent": 92.25 })),
            here("swap", json!({ "latestSwapPercent": 85 })),
            here("load", json!({ "latestLoadAverage15m": 8.01 })),
            here(
                "units",
                json!({
                    "failedSystemdUnitCount": 2,
                    "failedSystemdUnits": ["nginx.service", "postgresql.service"],
                }),
            ),
            here(
                "settings-refused",
                json!({ "collectorInstanceUid": "abc", "collectorConfigStatus": "failed" }),
            ),
            here(
                "collector-error",
                json!({ "collectorInstanceUid": "abc", "isCollectorHealthy": false }),
            ),
            here(
                "everything",
                json!({
                    "latestDiskPercent": 99,
                    "latestMemoryPercent": 91,
                    "failedSystemdUnitCount": 1,
                }),
            ),
        ],
    )
    .await?;

    let card = "/host/needs-attention";
    let (status, answer) = post_user(&harness.app, card, &person, project, json!({})).await?;
    assert_eq!(status, 200, "{answer}");
    let told = [
        "gone",
        "never-reported",
        "everything",
        "disk",
        "inodes",
        "memory",
        "swap",
        "load",
        "units",
        "settings-refused",
        "collector-error",
    ];
    assert_eq!(names(&answer), told);
    assert_eq!(answer["isTruncated"], false);

    let told_of = |name: &str| {
        let hosts = answer["hosts"].as_array().into_iter().flatten();
        let mut told = hosts.filter(|host| host["name"] == name);
        told.next().cloned().ok_or(format!("no {name}"))
    };
    let moment = |at: &str| json!({ "_type": "DateTime", "value": at });
    let mut disk = told_of("disk")?;
    let id = disk["_id"].take();
    assert!(Uuid::parse_str(id.as_str().ok_or("an ID")?).is_ok());
    assert_eq!(
        disk,
        json!({
            "_id": null,
            "name": "disk",
            "hostIdentifier": "disk.example.com",
            "osType": "linux",
            "createdAt": moment("2026-11-01T08:00:00.000Z"),
            "otelCollectorStatus": "connected",
            "lastSeenAt": moment("2026-12-01T11:59:00.000Z"),
            "cpuCores": 4,
            "latestCpuPercent": 35,
            "latestMemoryPercent": 40,
            "latestSwapPercent": 0,
            "latestDiskPercent": 96.5,
            "latestDiskMountpoint": "/var",
            "latestInodesPercent": 10,
            "latestInodesMountpoint": "/",
            "latestLoadAverage15m": 1,
            "failedSystemdUnitCount": 0,
            "failedSystemdUnits": [],
            "readingsUpdatedAt": moment("2026-12-01T11:59:00.000Z"),
            "collectionMethod": "Collector",
            "collectionIntervalInMinutes": 1,
            "collectorInstanceUid": null,
            "collectorRegisteredAt": null,
            "collectorConfigStatus": null,
            "isCollectorHealthy": null,
        })
    );
    let gone = told_of("gone")?;
    assert_eq!(gone["otelCollectorStatus"], "disconnected");
    assert_eq!(gone["lastSeenAt"], moment("2026-12-01T09:00:00.000Z"));
    let units = told_of("units")?;
    assert_eq!(units["failedSystemdUnitCount"], 2);
    let failed = json!(["nginx.service", "postgresql.service"]);
    assert_eq!(units["failedSystemdUnits"], failed);
    Ok(())
}

/// More hosts are short of memory than a line tells: the worst of them are told, that there are
/// more is said, and the one host with a full disk is there. A person who may read one of them
/// gets that one, and nobody without a permission to read hosts gets any.
#[tokio::test]
async fn no_line_pushes_out_anothers_worst_hosts_nor_those_a_person_may_read() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Large fleet").await?;
    let harness = build_harness(pool.clone(), project).await?;
    let short_of_memory = |nth: i32| {
        let percent = 90.0 + f64::from(nth) / 100.0;
        let differs = json!({ "latestMemoryPercent": percent });
        host(project, &format!("memory-{nth}"), &differs)
    };
    let mut hosts: Vec<Value> = (1..=501).map(short_of_memory).collect();
    let least = hosts[0]["_id"].clone();
    hosts.push(host(project, "disk", &json!({ "latestDiskPercent": 86 })));
    store(&pool, &hosts).await?;
    let label = seed_label(&pool, project, "Theirs").await?;
    sqlx::query(r#"INSERT INTO "HostLabel" ("hostId", "labelId") VALUES ($1::uuid, $2)"#)
        .bind(least.as_str())
        .bind(label)
        .execute(&pool)
        .await?;

    let person = |permission: UserPermission| {
        register_user(&harness.resolver, project, Uuid::new_v4(), vec![permission])
    };
    let card = "/host/needs-attention";
    let everybodys = person(UserPermission::allow("ReadHost"))?;
    let (status, answer) = post_user(&harness.app, card, &everybodys, project, json!({})).await?;
    assert_eq!(status, 200, "{answer}");
    let told = names(&answer);
    assert_eq!(told.len(), 501);
    assert_eq!(told[..3], ["disk", "memory-501", "memory-500"]);
    assert!(!told.contains(&"memory-1"));
    assert_eq!(answer["isTruncated"], true);

    let labelled = UserPermission::allow("ReadHost").with_labels([label.to_string()]);
    let theirs = person(labelled)?;
    let (status, answer) = post_user(&harness.app, card, &theirs, project, json!({})).await?;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(names(&answer), ["memory-1"]);
    assert_eq!(answer["isTruncated"], false);

    let nobodys = person(UserPermission::allow("ReadProjectMonitor"))?;
    let (status, answer) = post_user(&harness.app, card, &nobodys, project, json!({})).await?;
    assert_eq!(status, 422, "{answer}");
    assert_eq!(answer["hosts"], Value::Null);
    Ok(())
}
