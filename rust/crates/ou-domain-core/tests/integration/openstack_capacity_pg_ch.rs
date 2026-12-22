//! Live PostgreSQL + ClickHouse tests of `OpenStack:RefreshCapacity` (#14440), run on rows
//! written as the inventory writes them (Placement's numbers in `inventory:<class>:<field>`
//! facts) and on series in `MetricItemV3`:
//! - the snapshot a reporting cloud keeps is the one Node's Capacity page reads: Placement's
//!   resource classes, each zone's headroom, its overcommit from what hosts really use, each
//!   flavor's room, allocations no instance explains, and forecasts from a week of its own
//!   allocated series, read from its own batches only;
//! - the capacity series the alert templates read are handed to the metrics ingest;
//! - what is not due yet carries on from the last snapshot, and a cloud that stopped
//!   reporting is left as it was;
//! - a run with nowhere to write its series says so, and keeps the snapshot all the same;
//! - the worker runs the job itself.
//!
//! What each number is, case by case, is held to Node's own answers in `ou-openstack`'s
//! `tests/node_parity.rs`.

use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::infra_jobs::openstack_capacity::{
    run_openstack_refresh_capacity, CapacityStores, OPENSTACK_REFRESH_CAPACITY_JOB,
};
use ou_testkit::or_skip;
use ou_workers::catalog::find_job_spec;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::{ExecutorDeps, TelemetryImporter, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// What the job handed the metrics ingest.
#[derive(Debug, Default)]
struct RecordingIngest {
    imported: Mutex<Vec<(Uuid, String, Value)>>,
}

#[async_trait]
impl TelemetryImporter for RecordingIngest {
    async fn import_metrics(
        &self,
        project_id: Uuid,
        source_id: &str,
        payload: &Value,
    ) -> Result<usize, String> {
        self.imported
            .lock()
            .push((project_id, source_id.to_string(), payload.clone()));
        Ok(1)
    }

    async fn import_logs(&self, _: Uuid, _: &str, _: &Value) -> Result<usize, String> {
        Err("the capacity job hands no logs".to_string())
    }

    async fn admit(&self, _project_id: Uuid) -> Result<bool, String> {
        Ok(true)
    }
}

/// A project and one OpenStack cloud of it.
#[derive(Debug, Clone, Copy)]
struct Cloud {
    project_id: Uuid,
    id: Uuid,
}

async fn seed_cloud(pool: &PgPool, name: &str, status: &str) -> TestResult<Cloud> {
    let cloud = Cloud {
        project_id: Uuid::new_v4(),
        id: Uuid::new_v4(),
    };
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, $2, $3, 1)"#,
    )
    .bind(cloud.project_id)
    .bind(format!("OpenStack {name}"))
    .bind(format!("p-{}", cloud.project_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "otelCollectorStatus", "version")
           VALUES ($1, $2, $3, $4, $5, 1)"#,
    )
    .bind(cloud.id)
    .bind(cloud.project_id)
    .bind(name)
    .bind(format!("c-{}", cloud.id.simple()))
    .bind(status)
    .execute(pool)
    .await?;
    Ok(cloud)
}

/// One `OpenStackResource` row of `cloud`.
#[derive(Debug, Default)]
struct Resource<'a> {
    kind: &'a str,
    external_id: &'a str,
    name: &'a str,
    region: Option<&'a str>,
    zone: Option<&'a str>,
    hypervisor: Option<&'a str>,
    status: Option<&'a str>,
    vcpus: Option<i32>,
    memory_bytes: Option<i64>,
    disk_bytes: Option<i64>,
    disk_allocated_bytes: Option<i64>,
    facts: Value,
}

async fn seed_resource(pool: &PgPool, cloud: Cloud, resource: Resource<'_>) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "OpenStackResource"
           ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
            "regionName", "availabilityZone", "hypervisorName", "status", "vcpuCapacity",
            "memoryCapacityBytes", "diskCapacityBytes", "diskAllocatedBytes", "facts", "lastSeenAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(resource.kind)
    .bind(resource.external_id)
    .bind(resource.name)
    .bind(resource.region)
    .bind(resource.zone)
    .bind(resource.hypervisor)
    .bind(resource.status)
    .bind(resource.vcpus)
    .bind(resource.memory_bytes)
    .bind(resource.disk_bytes)
    .bind(resource.disk_allocated_bytes)
    .bind(resource.facts)
    .execute(pool)
    .await?;
    Ok(())
}

/// Two hypervisors of zone `nova`, 64 vCPUs, 128 GiB and 1000 GB each to promise, 40 vCPUs,
/// 32 GiB and 100 GB promised on each; an `m1.small` (2 vCPUs, 4 GiB, 20 GB) that three
/// instances on the first run; and a storage pool.
async fn seed_inventory(pool: &PgPool, cloud: Cloud) -> TestResult {
    for (index, host) in ["compute-1.example.internal", "compute-2.example.internal"]
        .into_iter()
        .enumerate()
    {
        seed_resource(
            pool,
            cloud,
            Resource {
                kind: "Hypervisor",
                external_id: &format!("RegionOne/hv-{index}"),
                name: host,
                region: Some("RegionOne"),
                zone: Some("nova"),
                hypervisor: Some(host),
                status: Some("up"),
                facts: json!({
                    "aggregates": "gpu, fast",
                    "inventory:VCPU:total": 16, "inventory:VCPU:ratio": 4, "inventory:VCPU:used": 40,
                    "inventory:MEMORY_MB:total": 131072, "inventory:MEMORY_MB:used": 32768,
                    "inventory:DISK_GB:total": 1000, "inventory:DISK_GB:used": 100,
                }),
                ..Resource::default()
            },
        )
        .await?;
    }
    seed_resource(
        pool,
        cloud,
        Resource {
            kind: "Flavor",
            external_id: "RegionOne/1",
            name: "m1.small",
            region: Some("RegionOne"),
            vcpus: Some(2),
            memory_bytes: Some(4 * 1024 * 1024 * 1024),
            disk_bytes: Some(20 * 1024 * 1024 * 1024),
            facts: json!({ "isPublic": true }),
            ..Resource::default()
        },
    )
    .await?;
    for index in 0..3 {
        seed_resource(
            pool,
            cloud,
            Resource {
                kind: "Instance",
                external_id: &format!("RegionOne/vm-{index}"),
                name: &format!("vm-{index}"),
                region: Some("RegionOne"),
                hypervisor: Some("compute-1"),
                status: Some("ACTIVE"),
                facts: json!({ "flavorId": "1" }),
                ..Resource::default()
            },
        )
        .await?;
    }
    seed_resource(
        pool,
        cloud,
        Resource {
            kind: "StoragePool",
            external_id: "RegionOne/ceph",
            name: "ceph",
            region: Some("RegionOne"),
            disk_bytes: Some(1_000_000_000_000),
            disk_allocated_bytes: Some(250_000_000_000),
            ..Resource::default()
        },
    )
    .await?;
    Ok(())
}

async fn snapshot_of(pool: &PgPool, cloud: Cloud) -> TestResult<Value> {
    Ok(
        sqlx::query_scalar(r#"SELECT "capacitySnapshot" FROM "OpenStackCloud" WHERE "_id" = $1"#)
            .bind(cloud.id)
            .fetch_one(pool)
            .await?,
    )
}

/// One gauge point in `MetricItemV3`, of a cloud's batch.
fn metric_row(
    project_id: Uuid,
    name: &str,
    value: f64,
    attributes: Value,
    at: DateTime<Utc>,
) -> Value {
    let keys: Vec<String> = attributes
        .as_object()
        .map(|attributes| attributes.keys().cloned().collect())
        .unwrap_or_default();
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
        "projectId": project_id.to_string(),
        "primaryEntityId": "",
        "primaryEntityType": "OpenStackCloud",
        "name": name,
        "metricPointType": "Gauge",
        "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "timeUnixNano": u64::try_from(at.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "attributes": attributes,
        "attributeKeys": keys,
        "value": value,
        "retentionDate": (at + Duration::days(30)).format("%Y-%m-%d %H:%M:%S").to_string(),
    })
}

async fn insert_metrics(clickhouse: &ClickHouseClient, rows: &[Value]) -> TestResult {
    let body = rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", body.as_bytes())
        .await?;
    Ok(())
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn find<'a>(rows: &'a Value, field: &str, value: &str) -> Option<&'a Value> {
    rows.as_array()?.iter().find(|row| row[field] == value)
}

#[tokio::test]
async fn a_reporting_cloud_s_capacity_is_kept_as_node_kept_it_and_its_series_are_written(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let cloud = seed_cloud(&pool, "prod", "connected").await?;
    seed_inventory(&pool, cloud).await?;
    let now = Utc::now();

    // Its zone's vCPUs grew one an hour for two days, to 79 of 128; another cloud's did not.
    let mut rows = Vec::new();
    for hours_ago in 1..=48 {
        let at = now - Duration::hours(hours_ago);
        let allocated = 80.0 - f64::from(i32::try_from(hours_ago).unwrap_or(0));
        for (cloud_name, value) in [("prod", allocated), ("other", 1.0)] {
            rows.push(metric_row(
                cloud.project_id,
                "openstack_capacity_allocated",
                value,
                json!({
                    "resource.openstack.cloud.name": cloud_name,
                    "openstack.region.name": "RegionOne",
                    "capacity_scope": "zone",
                    "capacity_name": "nova",
                    "resourcetype": "VCPU",
                }),
                at,
            ));
        }
    }
    // What its hosts' instances really use, at their peak over the day.
    for (host, cpu, memory) in [
        ("compute-1.example.internal", 40.0, 20.0),
        ("compute-2", 60.0, 30.0),
    ] {
        for (name, value) in [
            ("openstack.hypervisor.instances.cpu.utilization", cpu),
            ("openstack.hypervisor.instances.memory.utilization", memory),
        ] {
            rows.push(metric_row(
                cloud.project_id,
                name,
                value,
                json!({ "resource.openstack.cloud.name": "prod", "hostname": host }),
                now - Duration::hours(2),
            ));
        }
    }
    insert_metrics(&clickhouse, &rows).await?;

    let ingest = RecordingIngest::default();
    let cache = LocalCacheBackend::new(100);
    let run = run_openstack_refresh_capacity(
        CapacityStores {
            pool: &pool,
            clickhouse: Some(&clickhouse),
            importer: Some(&ingest),
            cache: &cache,
        },
        &JobDeadline::none(),
        now,
    )
    .await?;
    assert_eq!(run.refreshed, 1, "{}", run.summary());
    assert!(run.failed.is_empty(), "{}", run.summary());

    let snapshot = snapshot_of(&pool, cloud).await?;
    assert_eq!(snapshot["generatedAt"], iso(now));

    // The cloud, by Placement's resource classes.
    let vcpu = &snapshot["cloud"]["resources"][0];
    assert_eq!(vcpu["resourceClass"], "VCPU");
    assert_eq!(vcpu["capacity"], 128);
    assert_eq!(vcpu["used"], 80);
    assert_eq!(vcpu["free"], 48);
    assert_eq!(vcpu["percent"], 62.5);
    assert_eq!(vcpu["physical"], 32);
    assert_eq!(vcpu["allocationRatio"], 4);
    assert_eq!(
        snapshot["cloud"]["resources"][1]["resourceClass"],
        "MEMORY_MB"
    );
    assert_eq!(snapshot["cloud"]["hostCount"], 2);

    // Its zone: it cannot lose its larger host (80 promised, 64 left), and what is promised
    // beside what its hosts really use.
    let zone = &snapshot["zones"][0];
    assert_eq!(zone["name"], "nova");
    assert_eq!(zone["regionName"], "RegionOne");
    assert_eq!(zone["headroom"]["state"], "cannot-lose-a-host");
    assert_eq!(zone["headroom"]["resources"][0]["shortBy"], 16);
    let cpu = find(&zone["overcommit"], "resourceClass", "VCPU").ok_or("a vCPU reading")?;
    assert_eq!(cpu["realPercent"], 50);
    assert_eq!(cpu["busiestPercent"], 60);
    assert_eq!(cpu["hostsWithReading"], 2);
    assert_eq!(cpu["allocatedRatio"], 2.5);
    assert_eq!(cpu["ratioAtLine"], 4.5);
    assert_eq!(
        snapshot["aggregates"]
            .as_array()
            .map(|aggregates| aggregates
                .iter()
                .map(|a| a["name"].clone())
                .collect::<Vec<_>>()),
        Some(vec![json!("fast"), json!("gpu")])
    );

    // The flavor: room for 12 more, by vCPUs (24 free on each host), counted from inventories.
    let flavor = &snapshot["flavors"][0];
    assert_eq!(flavor["id"], "1");
    assert_eq!(flavor["name"], "m1.small");
    assert_eq!(
        flavor["resources"],
        json!({ "VCPU": 2, "MEMORY_MB": 4096, "DISK_GB": 20 })
    );
    assert_eq!(flavor["instanceCount"], 3);
    assert_eq!(flavor["fits"], 24);
    assert_eq!(flavor["hostsWithRoom"], 2);
    assert_eq!(flavor["source"], "inventories");
    assert_eq!(flavor["byZone"], json!({ "nova": 24 }));

    // Placement holds 40 vCPUs on each host, and the three instances explain 6 of them.
    assert_eq!(snapshot["mismatchesCheckedAt"], iso(now));
    let mismatches = snapshot["mismatches"].as_array().ok_or("mismatches")?;
    assert_eq!(mismatches.len(), 2);
    assert_eq!(
        mismatches[0]["hypervisorName"],
        "compute-2.example.internal"
    );
    assert_eq!(mismatches[0]["vcpuExcess"], 40);
    assert_eq!(mismatches[1]["vcpuExcess"], 34);
    assert_eq!(mismatches[1]["instanceCount"], 3);
    assert_eq!(mismatches[1]["since"], iso(now));

    // The pool, and when things fill: the zone's vCPUs in about two days, at their growth.
    let pool_row = &snapshot["pools"][0];
    assert_eq!(pool_row["kind"], "storage-pool");
    assert_eq!(pool_row["percent"], 25);
    assert_eq!(snapshot["forecastsReadAt"], iso(now));
    let forecast = snapshot["forecasts"]
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row["scope"] == "zone" && row["resourceClass"] == "VCPU")
        })
        .ok_or("a vCPU forecast")?;
    assert_eq!(forecast["forecast"]["state"], "days");
    let days = forecast["forecast"]["days"].as_f64().unwrap_or(0.0);
    assert!((days - 49.0 / 24.0).abs() < 0.01, "{days}");
    let memory = snapshot["forecasts"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["resourceClass"] == "MEMORY_MB"))
        .ok_or("a memory forecast")?;
    assert_eq!(memory["forecast"]["state"], "not-enough-history");

    // The series, handed to the metrics ingest as the cloud's.
    let imported = ingest.imported.lock().clone();
    assert_eq!(imported.len(), 1);
    let (project_id, source, payload) = &imported[0];
    assert_eq!(*project_id, cloud.project_id);
    assert_eq!(*source, cloud.id.to_string());
    let resource = &payload["resourceMetrics"][0];
    assert_eq!(
        resource["resource"]["attributes"],
        json!([{ "key": "openstack.cloud.name", "value": { "stringValue": "prod" } }])
    );
    let metrics = resource["scopeMetrics"][0]["metrics"]
        .as_array()
        .ok_or("metrics")?;
    let names: Vec<&str> = metrics
        .iter()
        .filter_map(|metric| metric["name"].as_str())
        .collect();
    assert_eq!(
        names,
        [
            "openstack_capacity_allocated",
            "openstack_capacity_total",
            "openstack_capacity_days_until_full",
            "openstack_capacity_flavor_fits",
            "openstack_capacity_can_lose_a_host",
        ]
    );
    let allocated = &metrics[0]["gauge"]["dataPoints"][0];
    assert_eq!(allocated["asDouble"], 80);
    assert_eq!(
        allocated["timeUnixNano"],
        format!("{}000000", now.timestamp_millis())
    );
    assert_eq!(
        allocated["attributes"],
        json!([
            { "key": "capacity_scope", "value": { "stringValue": "zone" } },
            { "key": "capacity_name", "value": { "stringValue": "nova" } },
            { "key": "resourcetype", "value": { "stringValue": "VCPU" } },
            { "key": "openstack.region.name", "value": { "stringValue": "RegionOne" } },
            { "key": "openstack_service", "value": { "stringValue": "placement" } },
        ])
    );
    let flavor_fits = &metrics[3]["gauge"]["dataPoints"][0];
    assert_eq!(flavor_fits["asDouble"], 24);
    let can_lose = &metrics[4]["gauge"]["dataPoints"][0];
    assert_eq!(can_lose["asDouble"], 0);
    Ok(())
}

#[tokio::test]
async fn reads_not_due_carry_on_and_a_cloud_that_stopped_reporting_is_left_as_it_was() -> TestResult
{
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let cloud = seed_cloud(&pool, "prod", "connected").await?;
    seed_inventory(&pool, cloud).await?;
    let silent = seed_cloud(&pool, "lab", "disconnected").await?;
    sqlx::query(r#"UPDATE "OpenStackCloud" SET "capacitySnapshot" = '{"generatedAt":"2026-01-01T00:00:00.000Z"}'::jsonb WHERE "_id" = $1"#)
        .bind(silent.id)
        .execute(&pool)
        .await?;
    let ingest = RecordingIngest::default();
    let cache = LocalCacheBackend::new(100);
    let stores = CapacityStores {
        pool: &pool,
        clickhouse: None,
        importer: Some(&ingest),
        cache: &cache,
    };
    let now = Utc::now();
    let first = run_openstack_refresh_capacity(stores, &JobDeadline::none(), now).await?;
    assert_eq!(
        (first.refreshed, first.clouds),
        (1, 1),
        "{}",
        first.summary()
    );

    // Two more instances arrive. Two minutes on, instances by host are not read again: what
    // was counted carries on, as do the findings and when they were checked.
    for index in 3..5 {
        seed_resource(
            &pool,
            cloud,
            Resource {
                kind: "Instance",
                external_id: &format!("RegionOne/vm-{index}"),
                name: &format!("vm-{index}"),
                region: Some("RegionOne"),
                hypervisor: Some("compute-2"),
                status: Some("ACTIVE"),
                facts: json!({ "flavorId": "1" }),
                ..Resource::default()
            },
        )
        .await?;
    }
    let later = now + Duration::minutes(2);
    run_openstack_refresh_capacity(stores, &JobDeadline::none(), later).await?;
    let snapshot = snapshot_of(&pool, cloud).await?;
    assert_eq!(snapshot["generatedAt"], iso(later));
    assert_eq!(snapshot["mismatchesCheckedAt"], iso(now));
    assert_eq!(snapshot["flavors"][0]["instanceCount"], 3);
    assert_eq!(snapshot["mismatches"][0]["vcpuExcess"], 40);
    // With no metric store, no forecast was read, and none is due to be said.
    assert_eq!(snapshot["forecastsReadAt"], Value::Null);
    assert_eq!(snapshot["forecasts"], json!([]));

    // A quarter of an hour on, they are read again.
    let quarter = now + Duration::minutes(15);
    run_openstack_refresh_capacity(stores, &JobDeadline::none(), quarter).await?;
    let snapshot = snapshot_of(&pool, cloud).await?;
    assert_eq!(snapshot["mismatchesCheckedAt"], iso(quarter));
    assert_eq!(snapshot["flavors"][0]["instanceCount"], 5);
    assert_eq!(snapshot["mismatches"][0]["vcpuExcess"], 36);
    assert_eq!(snapshot["mismatches"][0]["since"], iso(now));

    // The cloud that stopped reporting kept what it had.
    assert_eq!(
        snapshot_of(&pool, silent).await?,
        json!({ "generatedAt": "2026-01-01T00:00:00.000Z" })
    );
    Ok(())
}

#[tokio::test]
async fn a_run_with_nowhere_to_write_its_series_says_so_and_keeps_the_snapshot() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let cloud = seed_cloud(&pool, "prod", "connected").await?;
    seed_inventory(&pool, cloud).await?;
    let cache = LocalCacheBackend::new(100);
    let run = run_openstack_refresh_capacity(
        CapacityStores {
            pool: &pool,
            clickhouse: None,
            importer: None,
            cache: &cache,
        },
        &JobDeadline::none(),
        Utc::now(),
    )
    .await?;
    assert_eq!(run.refreshed, 0);
    assert_eq!(run.failed.len(), 1);
    assert!(
        run.summary()
            .contains("its capacity series were not written"),
        "{}",
        run.summary()
    );
    assert_eq!(snapshot_of(&pool, cloud).await?["cloud"]["hostCount"], 2);
    Ok(())
}

#[tokio::test]
async fn the_worker_runs_the_job_itself() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let cloud = seed_cloud(&pool, "prod", "connected").await?;
    seed_inventory(&pool, cloud).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    );
    let ingest: Arc<dyn TelemetryImporter> = Arc::new(RecordingIngest::default());
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(LocalCacheBackend::new(100)),
    )
    .with_telemetry_importer(Arc::clone(&ingest));
    let (stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    ou_workers::register_executors(&mut registry, &deps);
    ou_domain_core::register_executors(&mut registry, &deps);
    let spec =
        find_job_spec(OPENSTACK_REFRESH_CAPACITY_JOB, false).ok_or("the catalog has the job")?;
    assert!(
        registry.runs(spec),
        "the job is run, not refused as not ported"
    );
    let ctx = WorkerJobContext::new(
        OPENSTACK_REFRESH_CAPACITY_JOB,
        spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    let result = registry.resolve(spec).execute(spec, &ctx).await?;
    assert_eq!(
        stub.execution_count(OPENSTACK_REFRESH_CAPACITY_JOB),
        0,
        "the stub ran"
    );
    assert_eq!(result.records_processed, 1, "{}", result.summary);
    assert_eq!(
        snapshot_of(&pool, cloud).await?["cloud"]["resources"][0]["resourceClass"],
        "VCPU"
    );
    Ok(())
}
