//! Live PostgreSQL tests of `OpenStack:RefreshUsage` (#14440), run on rows written as the
//! inventory writes them and through the alerts' own hooks:
//! - a reporting cloud's projects are counted reading by reading, from what they hold times the
//!   time since the last reading: this month's rows, the last hours of a month that ended, and the
//!   day a reading closes, each priced by the cloud's price list;
//! - the snapshot the Spend page reads is kept on the cloud, with what could be reclaimed;
//! - a reading another worker saved first counts nothing, and moves nothing;
//! - the first reading of a day removes what's older than anyone reads;
//! - a budget raises an alert on the cloud's Alerts page that its on-call policies page, once a
//!   month, says what it has spent, and resolves its alerts when the month is over; a budget with
//!   nothing priced stays unchecked;
//! - a project's budget alert gets the labels and owners of the rules on its project or domain,
//!   and its feed says which rules added them;
//! - a cloud that stopped reporting is not read;
//! - the worker runs the job itself.
//!
//! What each number is, case by case, is held to Node's own refresh in `ou-openstack`'s
//! `tests/node_refresh_parity.rs`.

use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::infra_jobs::openstack_usage::{
    run_openstack_refresh_usage, save_reading, OPENSTACK_REFRESH_USAGE_JOB,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_jobs::PgJobQueue;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_testkit::or_skip;
use ou_workers::catalog::find_job_spec;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::{ExecutorDeps, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const GIB: i64 = 1024 * 1024 * 1024;

/// The stores a job is given, with the hooks the alerts are created and resolved through.
async fn deps_for(pool: &PgPool) -> TestResult<ExecutorDeps> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    Ok(ExecutorDeps::new(pool.clone(), Arc::new(service), cache.clone()).with_pubsub(cache))
}

/// A project, its alert states and severity, an on-call policy, and an OpenStack cloud of it.
#[derive(Debug, Clone, Copy)]
struct Cloud {
    project_id: Uuid,
    id: Uuid,
    resolved_state: Uuid,
    policy_id: Uuid,
}

async fn seed_cloud(
    pool: &PgPool,
    name: &str,
    status: &str,
    price_list: Value,
) -> TestResult<Cloud> {
    let cloud = Cloud {
        project_id: Uuid::new_v4(),
        id: Uuid::new_v4(),
        resolved_state: Uuid::new_v4(),
        policy_id: Uuid::new_v4(),
    };
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, $2, $3, 1)"#,
    )
    .bind(cloud.project_id)
    .bind(format!("OpenStack {name}"))
    .bind(format!("p-{}", cloud.project_id.simple()))
    .execute(pool)
    .await?;
    for (id, state, order, is_created, is_resolved) in [
        (Uuid::new_v4(), "Triggered", 1, true, false),
        (Uuid::new_v4(), "Acknowledged", 2, false, false),
        (cloud.resolved_state, "Resolved", 3, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#f59e0b', $4, $5, $6, $7)"#,
        )
        .bind(id)
        .bind(cloud.project_id)
        .bind(state)
        .bind(order)
        .bind(is_created)
        .bind(state == "Acknowledged")
        .bind(is_resolved)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', $3, '#f97316', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(cloud.project_id)
    .bind(format!("s-{}", cloud.project_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Cloud on call', $3)"#,
    )
    .bind(cloud.policy_id)
    .bind(cloud.project_id)
    .bind(format!("ocp-{}", cloud.policy_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "otelCollectorStatus",
               "priceList", "version")
           VALUES ($1, $2, $3, $4, $5, $6, 1)"#,
    )
    .bind(cloud.id)
    .bind(cloud.project_id)
    .bind(name)
    .bind(format!("c-{}", cloud.id.simple()))
    .bind(status)
    .bind(price_list)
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
    project: Option<&'a str>,
    hypervisor: Option<&'a str>,
    status: Option<&'a str>,
    vcpus: Option<i32>,
    memory_bytes: Option<i64>,
    disk_bytes: Option<i64>,
    facts: Value,
    first_seen: Option<DateTime<Utc>>,
}

async fn seed_resource(pool: &PgPool, cloud: Cloud, resource: Resource<'_>) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "OpenStackResource"
           ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
            "regionName", "hypervisorName", "openStackProjectId", "status", "vcpuCapacity",
            "memoryCapacityBytes", "diskCapacityBytes", "facts", "lastSeenAt", "createdAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'RegionOne', $7, $8, $9, $10, $11, $12, $13, NOW(),
                   COALESCE($14, NOW()))"#,
    )
    .bind(Uuid::new_v4())
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(resource.kind)
    .bind(resource.external_id)
    .bind(resource.name)
    .bind(resource.hypervisor)
    .bind(resource.project)
    .bind(resource.status)
    .bind(resource.vcpus)
    .bind(resource.memory_bytes)
    .bind(resource.disk_bytes)
    .bind(resource.facts)
    .bind(resource.first_seen)
    .execute(pool)
    .await?;
    Ok(())
}

/// Project `p1` (web, of domain Engineering) runs two `m1.small` (2 vCPUs, 4 GiB) and holds a
/// 100 GiB volume; `p2` has one shut off and holds a floating IP. A 50 GiB volume attached to
/// nothing has sat available for 400 days.
async fn seed_inventory(pool: &PgPool, cloud: Cloud, now: DateTime<Utc>) -> TestResult {
    seed_resource(
        pool,
        cloud,
        Resource {
            kind: "Flavor",
            external_id: "RegionOne/1",
            name: "m1.small",
            vcpus: Some(2),
            memory_bytes: Some(4 * GIB),
            disk_bytes: Some(20 * GIB),
            facts: json!({}),
            ..Resource::default()
        },
    )
    .await?;
    for (index, project, status) in [
        (0, "p1", "ACTIVE"),
        (1, "p1", "ACTIVE"),
        (2, "p2", "SHUTOFF"),
    ] {
        seed_resource(
            pool,
            cloud,
            Resource {
                kind: "Instance",
                external_id: &format!("RegionOne/vm-{index}"),
                name: &format!("vm-{index}"),
                project: Some(project),
                hypervisor: Some("compute-1"),
                status: Some(status),
                facts: json!({ "flavorId": "1", "imageId": "img-1" }),
                ..Resource::default()
            },
        )
        .await?;
    }
    seed_resource(
        pool,
        cloud,
        Resource {
            kind: "Volume",
            external_id: "RegionOne/vol-1",
            name: "data",
            project: Some("p1"),
            status: Some("in-use"),
            disk_bytes: Some(100 * GIB),
            facts: json!({ "volumeType": "ssd", "attachedToInstance": "vm-0" }),
            ..Resource::default()
        },
    )
    .await?;
    seed_resource(
        pool,
        cloud,
        Resource {
            kind: "Volume",
            external_id: "RegionOne/vol-2",
            name: "forgotten",
            project: Some("p2"),
            status: Some("available"),
            disk_bytes: Some(50 * GIB),
            facts: json!({ "volumeType": "ssd", "attachedToInstance": null }),
            first_seen: Some(now - Duration::days(400)),
            ..Resource::default()
        },
    )
    .await?;
    seed_resource(
        pool,
        cloud,
        Resource {
            kind: "FloatingIp",
            external_id: "RegionOne/fip-1",
            name: "203.0.113.7",
            project: Some("p2"),
            status: Some("ACTIVE"),
            facts: json!({ "routerId": "r-1", "portId": "port-1" }),
            ..Resource::default()
        },
    )
    .await?;
    for (id, name, facts) in [
        ("p1", "web", json!({ "domainId": "d1" })),
        ("p2", "batch", json!({ "domainId": "d1" })),
    ] {
        seed_resource(
            pool,
            cloud,
            Resource {
                kind: "Project",
                external_id: id,
                name,
                facts,
                ..Resource::default()
            },
        )
        .await?;
    }
    seed_resource(
        pool,
        cloud,
        Resource {
            kind: "Domain",
            external_id: "d1",
            name: "Engineering",
            facts: json!({}),
            ..Resource::default()
        },
    )
    .await?;
    Ok(())
}

async fn seed_budget(
    pool: &PgPool,
    cloud: Cloud,
    name: &str,
    project: Option<&str>,
    amount: f64,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackBudget" ("_id", "version", "projectId", "openStackCloudId",
               "openStackProjectId", "name", "monthlyAmount", "alertThresholds")
           VALUES ($1, 1, $2, $3, $4, $5, $6::float8::numeric, '80,100')"#,
    )
    .bind(id)
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(project)
    .bind(name)
    .bind(amount)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OpenStackBudgetOnCallDutyPolicy" ("openStackBudgetId", "onCallDutyPolicyId")
           VALUES ($1, $2)"#,
    )
    .bind(id)
    .bind(cloud.policy_id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A usage row as kept.
#[derive(Debug, Clone, PartialEq)]
struct UsageRow {
    period: String,
    project: String,
    name: Option<String>,
    domain_name: Option<String>,
    vcpu_hours: f64,
    memory_gb_hours: f64,
    volume_gb_hours: f64,
    floating_ip_hours: f64,
    estimated_cost: Option<f64>,
    sort_value: f64,
}

async fn usage_rows(pool: &PgPool, cloud: Cloud) -> TestResult<Vec<UsageRow>> {
    let rows = sqlx::query(
        r#"SELECT "period", "openStackProjectId", "name", "domainName",
                  "vcpuHours"::float8 AS "vcpuHours", "memoryGbHours"::float8 AS "memoryGbHours",
                  "volumeGbHours"::float8 AS "volumeGbHours",
                  "floatingIpHours"::float8 AS "floatingIpHours",
                  "estimatedCost"::float8 AS "estimatedCost", "sortValue"::float8 AS "sortValue"
           FROM "OpenStackProjectUsage"
           WHERE "openStackCloudId" = $1
           ORDER BY "period", "openStackProjectId""#,
    )
    .bind(cloud.id)
    .fetch_all(pool)
    .await?;
    let mut usage = Vec::new();
    for row in rows {
        usage.push(UsageRow {
            period: row.try_get("period")?,
            project: row.try_get("openStackProjectId")?,
            name: row.try_get("name")?,
            domain_name: row.try_get("domainName")?,
            vcpu_hours: row
                .try_get::<Option<f64>, _>("vcpuHours")?
                .unwrap_or(f64::NAN),
            memory_gb_hours: row
                .try_get::<Option<f64>, _>("memoryGbHours")?
                .unwrap_or(f64::NAN),
            volume_gb_hours: row
                .try_get::<Option<f64>, _>("volumeGbHours")?
                .unwrap_or(f64::NAN),
            floating_ip_hours: row
                .try_get::<Option<f64>, _>("floatingIpHours")?
                .unwrap_or(f64::NAN),
            estimated_cost: row.try_get("estimatedCost")?,
            sort_value: row.try_get("sortValue")?,
        });
    }
    Ok(usage)
}

async fn cloud_state(pool: &PgPool, cloud: Cloud) -> TestResult<(Option<DateTime<Utc>>, Value)> {
    let row = sqlx::query(
        r#"SELECT "usageReadAt", "spendSnapshot" FROM "OpenStackCloud" WHERE "_id" = $1"#,
    )
    .bind(cloud.id)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("usageReadAt")?,
        row.try_get::<Option<Value>, _>("spendSnapshot")?
            .unwrap_or(Value::Null),
    ))
}

fn close(actual: Option<f64>, expected: f64) -> bool {
    actual.is_some_and(|value| (value - expected).abs() < 1e-9)
}

async fn run_at(
    deps: &ExecutorDeps,
    at: DateTime<Utc>,
) -> TestResult<ou_domain_core::infra_jobs::openstack_usage::UsageRun> {
    Ok(run_openstack_refresh_usage(deps, &JobDeadline::none(), || at).await?)
}

#[tokio::test]
async fn each_reading_counts_what_the_projects_held_since_the_last_and_keeps_the_spend_page(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let deps = deps_for(&pool).await?;
    // The last half hour of November.
    let start = Utc
        .with_ymd_and_hms(2026, 11, 30, 23, 30, 0)
        .single()
        .ok_or("a time")?;
    let cloud = seed_cloud(
        &pool,
        "east",
        "connected",
        json!({ "currency": "EUR", "vcpuHour": 0.1, "memoryGbHour": 0.01, "volumeGbHour": 0.001, "floatingIpHour": 0.01 }),
    )
    .await?;
    seed_inventory(&pool, cloud, start).await?;
    let silent = seed_cloud(&pool, "west", "disconnected", json!({ "vcpuHour": 1 })).await?;
    seed_inventory(&pool, silent, start).await?;

    // The first reading counts nothing: there was no last one.
    let run = run_at(&deps, start).await?;
    assert_eq!((run.clouds, run.refreshed), (1, 1), "{}", run.summary());
    let (read_at, snapshot) = cloud_state(&pool, cloud).await?;
    assert_eq!(read_at, Some(start));
    assert_eq!(snapshot["readAt"], json!("2026-11-30T23:30:00.000Z"));
    assert_eq!(snapshot["month"], json!("2026-11"));
    assert_eq!(snapshot["currency"], json!("EUR"));
    assert_eq!(snapshot["coverage"]["countedHours"], json!(0));
    let rows = usage_rows(&pool, cloud).await?;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows
        .iter()
        .all(|row| row.period == "2026-11" && row.vcpu_hours == 0.0));
    assert_eq!(rows[0].name.as_deref(), Some("web"));
    assert_eq!(rows[0].domain_name.as_deref(), Some("Engineering"));
    // What could be reclaimed: the volume nothing has used for 400 days.
    let volumes = snapshot["waste"]
        .as_array()
        .and_then(|findings| {
            findings
                .iter()
                .find(|finding| finding["rule"] == json!("unattached-volume"))
        })
        .ok_or("an unattached-volume finding")?;
    assert_eq!(volumes["count"], json!(1));
    assert_eq!(volumes["items"][0]["id"], json!("RegionOne/vol-2"));
    assert_eq!(volumes["frees"]["storageGb"], json!(50));
    assert_eq!(volumes["monthlyAmount"], json!(36.5));
    // A cloud that stopped reporting is not read.
    assert!(usage_rows(&pool, silent).await?.is_empty());
    assert_eq!(cloud_state(&pool, silent).await?, (None, Value::Null));

    // A quarter of an hour later: two running m1.small and 100 GiB for p1, one shut off and a
    // floating IP for p2.
    let quarter = start + Duration::minutes(15);
    run_at(&deps, quarter).await?;
    let rows = usage_rows(&pool, cloud).await?;
    let web = rows
        .iter()
        .find(|row| row.project == "p1")
        .ok_or("p1's row")?;
    assert!(close(Some(web.vcpu_hours), 1.0), "{web:?}");
    assert!(close(Some(web.memory_gb_hours), 2.0), "{web:?}");
    assert!(close(Some(web.volume_gb_hours), 25.0), "{web:?}");
    // 1 vCPU-hour at 0.1, 2 GB-hours at 0.01 and 25 GB-hours at 0.001.
    assert!(close(web.estimated_cost, 0.145), "{web:?}");
    assert!(close(Some(web.sort_value), 0.145), "{web:?}");
    let batch = rows
        .iter()
        .find(|row| row.project == "p2")
        .ok_or("p2's row")?;
    assert!(close(Some(batch.vcpu_hours), 0.5), "{batch:?}");
    assert!(close(Some(batch.floating_ip_hours), 0.25), "{batch:?}");
    // And the 50 GiB nothing is attached to, which it still holds.
    assert!(close(Some(batch.volume_gb_hours), 12.5), "{batch:?}");
    assert!(close(batch.estimated_cost, 0.075), "{batch:?}");
    let (read_at, snapshot) = cloud_state(&pool, cloud).await?;
    assert_eq!(read_at, Some(quarter));
    assert_eq!(snapshot["thisMonth"], json!(0.22));
    assert_eq!(snapshot["coverage"]["countedHours"], json!(0.25));
    assert_eq!(
        snapshot["coverage"]["firstReadAt"],
        json!("2026-11-30T23:30:00.000Z")
    );
    assert_eq!(snapshot["projectCount"], json!(2));
    assert_eq!(snapshot["source"], json!("price-list"));

    // A reading another worker saved first counts nothing, and moves nothing.
    let saved = save_reading(
        &pool,
        cloud.project_id,
        cloud.id,
        &[],
        Some(start),
        quarter + Duration::minutes(1),
        &json!({ "readAt": "stale", "month": "2026-11" }),
    )
    .await?;
    assert!(!saved);
    assert_eq!(cloud_state(&pool, cloud).await?.0, Some(quarter));

    // Rows older than anyone reads, which the first reading of a day removes.
    for period in ["2026-09-01", "2025-10", "2026-10-15", "2026-01"] {
        sqlx::query(
            r#"INSERT INTO "OpenStackProjectUsage" ("_id", "version", "projectId", "openStackCloudId",
                   "openStackProjectId", "period", "sortValue")
               VALUES ($1, 1, $2, $3, 'p1', $4, 0)"#,
        )
        .bind(Uuid::new_v4())
        .bind(cloud.project_id)
        .bind(cloud.id)
        .bind(period)
        .execute(&pool)
        .await?;
    }

    // Across midnight and the month's end: the last 15 minutes of November are November's, the
    // first 15 of December December's, and November 30th is kept as a day.
    let december = quarter + Duration::minutes(30);
    run_at(&deps, december).await?;
    let rows = usage_rows(&pool, cloud).await?;
    let periods: Vec<(&str, &str)> = rows
        .iter()
        .map(|row| (row.period.as_str(), row.project.as_str()))
        .collect();
    assert_eq!(
        periods,
        vec![
            ("2026-01", "p1"),
            ("2026-10-15", "p1"),
            ("2026-11", "p1"),
            ("2026-11", "p2"),
            ("2026-11-30", "p1"),
            ("2026-11-30", "p2"),
            ("2026-12", "p1"),
            ("2026-12", "p2"),
        ]
    );
    let of = |period: &str, project: &str| {
        rows.iter()
            .find(|row| row.period == period && row.project == project)
            .cloned()
    };
    assert!(close(of("2026-11", "p1").map(|row| row.vcpu_hours), 2.0));
    assert!(close(of("2026-11-30", "p1").map(|row| row.vcpu_hours), 2.0));
    assert_eq!(
        of("2026-11-30", "p1").and_then(|row| row.estimated_cost),
        None
    );
    assert!(close(of("2026-12", "p1").map(|row| row.vcpu_hours), 1.0));
    let (_, snapshot) = cloud_state(&pool, cloud).await?;
    assert_eq!(snapshot["month"], json!("2026-12"));
    assert_eq!(snapshot["months"][0]["month"], json!("2026-11"));
    assert_eq!(snapshot["months"][0]["vcpuHours"], json!(3));
    assert_eq!(snapshot["days"][0]["day"], json!("2026-11-30"));
    assert_eq!(snapshot["lastMonthCoverage"]["countedHours"], json!(0.5));
    assert_eq!(snapshot["coverage"]["countedHours"], json!(0.25));
    Ok(())
}

#[tokio::test]
async fn a_budget_alerts_once_a_month_on_the_cloud_and_resolves_when_it_is_over() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let deps = deps_for(&pool).await?;
    let start = Utc
        .with_ymd_and_hms(2026, 11, 30, 23, 0, 0)
        .single()
        .ok_or("a time")?;
    let cloud = seed_cloud(
        &pool,
        "east",
        "connected",
        json!({ "vcpuHour": 0.1, "memoryGbHour": 0.01, "volumeGbHour": 0.001, "floatingIpHour": 0.01 }),
    )
    .await?;
    seed_inventory(&pool, cloud, start).await?;
    let web = seed_budget(&pool, cloud, "Web", Some("p1"), 0.1).await?;
    let whole = seed_budget(&pool, cloud, "Everything", None, 1000.0).await?;
    let gone = seed_budget(&pool, cloud, "Gone", Some("p9"), 1.0).await?;

    run_at(&deps, start).await?;
    run_at(&deps, start + Duration::minutes(15)).await?;

    // At the first reading p1 had used nothing, holding what it held on course for 0.58 of its
    // 0.1; at the second it has used 0.145: past both thresholds, the highest alerting.
    let alerts = sqlx::query(
        r#"SELECT a."_id", a."title", a."description", a."seriesFingerprint",
                  (SELECT COUNT(*) FROM "AlertOpenStackCloud" c
                    WHERE c."alertId" = a."_id" AND c."openStackCloudId" = $2) AS "onCloud",
                  (SELECT COUNT(*) FROM "AlertOnCallDutyPolicy" p
                    WHERE p."alertId" = a."_id" AND p."onCallDutyPolicyId" = $3) AS "paging"
           FROM "Alert" a WHERE a."projectId" = $1 AND a."deletedAt" IS NULL
           ORDER BY a."seriesFingerprint""#,
    )
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(cloud.policy_id)
    .fetch_all(&pool)
    .await?;
    let fingerprints: Vec<String> = alerts
        .iter()
        .map(|alert| alert.try_get("seriesFingerprint"))
        .collect::<Result<_, _>>()?;
    assert_eq!(
        fingerprints,
        vec![
            format!("openstack-budget:{web}:2026-11:projection"),
            format!("openstack-budget:{web}:2026-11:threshold-100"),
        ]
    );
    let titles: Vec<String> = alerts
        .iter()
        .map(|alert| alert.try_get("title"))
        .collect::<Result<_, _>>()?;
    assert_eq!(
        titles,
        vec![
            "OpenStack budget \"Web\" is on course to be passed".to_string(),
            "OpenStack budget \"Web\" passed 100%".to_string(),
        ]
    );
    // In the price list's currency, which is USD where it names none, as Node wrote them.
    let descriptions: Vec<String> = alerts
        .iter()
        .map(|alert| alert.try_get("description"))
        .collect::<Result<_, _>>()?;
    assert_eq!(
        descriptions,
        vec![
            "Holding what it holds now, this month's estimated usage of project web of OpenStack cloud east is on course for $0.58, over the $0.10 budget. $0.00 (0%) has been used so far, with 0 days to go. This is an estimate from your own prices or CloudKitty's rates, not a bill.".to_string(),
            "This month's estimated usage of project web of OpenStack cloud east is $0.15 of the $0.10 budget (145%), with 0 days of the month to go. Holding what it holds now, the month is on course for $0.58. This is an estimate from your own prices or CloudKitty's rates, not a bill.".to_string(),
        ]
    );
    for alert in &alerts {
        assert_eq!(alert.try_get::<i64, _>("onCloud")?, 1);
        assert_eq!(alert.try_get::<i64, _>("paging")?, 1);
    }
    let alert_ids: Vec<String> = alerts
        .iter()
        .map(|alert| alert.try_get::<Uuid, _>("_id").map(|id| id.to_string()))
        .collect::<Result<_, _>>()?;

    let budget = |id: Uuid| {
        let pool = pool.clone();
        async move {
            let row = sqlx::query(
                r#"SELECT "spentThisMonth"::float8 AS "spent", "projectedThisMonth"::float8 AS "projected",
                          "lastCheckedAt", "alertState"
                   FROM "OpenStackBudget" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await?;
            Ok::<_, sqlx::Error>((
                row.try_get::<Option<f64>, _>("spent")?,
                row.try_get::<Option<f64>, _>("projected")?,
                row.try_get::<Option<DateTime<Utc>>, _>("lastCheckedAt")?,
                row.try_get::<Option<Value>, _>("alertState")?
                    .unwrap_or(Value::Null),
            ))
        }
    };
    let (spent, _, checked, state) = budget(web).await?;
    assert!(close(spent, 0.145));
    assert_eq!(checked, Some(start + Duration::minutes(15)));
    assert_eq!(state["month"], json!("2026-11"));
    assert_eq!(state["thresholds"], json!([80, 100]));
    assert_eq!(state["projection"], json!(true));
    assert_eq!(state["alertIds"], json!(alert_ids));
    let (spent, _, checked, state) = budget(whole).await?;
    assert!(close(spent, 0.22));
    assert!(checked.is_some());
    assert_eq!(state["alertIds"], json!([]));
    // A project with nothing priced: no figures, which isn't a budget in good shape.
    let (spent, projected, checked, _) = budget(gone).await?;
    assert_eq!((spent, projected, checked), (None, None, None));

    // Once a month: a reading later in November raises nothing again.
    run_at(&deps, start + Duration::minutes(30)).await?;
    let count: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Alert" WHERE "projectId" = $1"#)
        .bind(cloud.project_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 2);

    // In December November's alerts are resolved, and the budget starts the month again.
    run_at(&deps, start + Duration::minutes(75)).await?;
    for alert_id in &alert_ids {
        let resolved: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "alertStateId" FROM "AlertStateTimeline"
               WHERE "alertId" = $1::uuid AND "alertStateId" = $2
                 AND "rootCause" = 'Resolved by OneUptime: the month this OpenStack budget alert was raised in is over.'"#,
        )
        .bind(alert_id)
        .bind(cloud.resolved_state)
        .fetch_optional(&pool)
        .await?;
        assert_eq!(resolved, Some(cloud.resolved_state), "{alert_id}");
    }
    let (_, _, _, state) = budget(web).await?;
    assert_eq!(state["month"], json!("2026-12"));
    Ok(())
}

/// What a budget told is of its amount then: once it is raised, what is not so of it any more is over,
/// and passing the new amount is told as passing the first one was.
#[tokio::test]
async fn a_budget_that_is_raised_alerts_again_in_the_same_month() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let deps = deps_for(&pool).await?;
    let start = Utc
        .with_ymd_and_hms(2026, 11, 30, 23, 0, 0)
        .single()
        .ok_or("a time")?;
    let prices = json!({ "vcpuHour": 0.1, "memoryGbHour": 0.01, "volumeGbHour": 0.001, "floatingIpHour": 0.01 });
    let cloud = seed_cloud(&pool, "east", "connected", prices).await?;
    seed_inventory(&pool, cloud, start).await?;
    let web = seed_budget(&pool, cloud, "Web", Some("p1"), 0.1).await?;
    // How many alerts of each kind are open, and how many are resolved as the budget was changed.
    let alerts = || async {
        let counted: Vec<(String, i64, i64)> = sqlx::query_as(
            r#"SELECT a."seriesFingerprint",
                      COUNT(*) FILTER (WHERE a."currentAlertStateId" <> $2),
                      COUNT(*) FILTER (WHERE EXISTS (
                          SELECT 1 FROM "AlertStateTimeline" t
                          WHERE t."alertId" = a."_id" AND t."alertStateId" = $2
                            AND t."rootCause" LIKE '%the budget was changed%'))
               FROM "Alert" a WHERE a."projectId" = $1 AND a."deletedAt" IS NULL
               GROUP BY a."seriesFingerprint" ORDER BY a."seriesFingerprint""#,
        )
        .bind(cloud.project_id)
        .bind(cloud.resolved_state)
        .fetch_all(&pool)
        .await?;
        Ok::<_, sqlx::Error>(counted)
    };
    let told = |projection: (i64, i64), passed: (i64, i64)| {
        let name = |kind: &str| format!("openstack-budget:{web}:2026-11:{kind}");
        vec![
            (name("projection"), projection.0, projection.1),
            (name("threshold-100"), passed.0, passed.1),
        ]
    };

    run_at(&deps, start).await?;
    run_at(&deps, start + Duration::minutes(15)).await?;
    assert_eq!(alerts().await?, told((1, 0), (1, 0)));

    // $0.29 of $0.40 are used at the next reading, and the month is on course for $0.58 still.
    sqlx::query(r#"UPDATE "OpenStackBudget" SET "monthlyAmount" = 0.4 WHERE "_id" = $1"#)
        .bind(web)
        .execute(&pool)
        .await?;
    run_at(&deps, start + Duration::minutes(30)).await?;
    assert_eq!(alerts().await?, told((1, 0), (0, 1)));

    run_at(&deps, start + Duration::minutes(45)).await?;
    assert_eq!(alerts().await?, told((1, 0), (1, 1)));
    Ok(())
}

#[tokio::test]
async fn a_budget_raises_its_alerts_once_the_server_opens_alerts_again() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let deps = deps_for(&pool).await?;
    let settings = [("DISABLE_AUTOMATIC_ALERT_CREATION", "true")];
    let no_alerts = deps.clone().with_env(EnvSource::from_pairs(settings));
    let start = Utc
        .with_ymd_and_hms(2026, 11, 30, 23, 0, 0)
        .single()
        .ok_or("a time")?;
    let prices = json!({ "vcpuHour": 0.1, "memoryGbHour": 0.01, "volumeGbHour": 0.001, "floatingIpHour": 0.01 });
    let cloud = seed_cloud(&pool, "east", "connected", prices).await?;
    seed_inventory(&pool, cloud, start).await?;
    let web = seed_budget(&pool, cloud, "Web", Some("p1"), 0.1).await?;
    let alerts = || {
        sqlx::query_scalar::<_, String>(
            r#"SELECT "seriesFingerprint" FROM "Alert" WHERE "projectId" = $1 ORDER BY 1"#,
        )
        .bind(cloud.project_id)
        .fetch_all(&pool)
    };

    // It is on course to be passed first, and passed at the next reading.
    for minutes in [0, 15] {
        run_at(&no_alerts, start + Duration::minutes(minutes)).await?;
        assert!(alerts().await?.is_empty());
        let state: Value =
            sqlx::query_scalar(r#"SELECT "alertState" FROM "OpenStackBudget" WHERE "_id" = $1"#)
                .bind(web)
                .fetch_one(&pool)
                .await?;
        assert_eq!(state["thresholds"], json!([]));
        assert_ne!(state["projection"], json!(true));
    }
    for minutes in [30, 45] {
        run_at(&deps, start + Duration::minutes(minutes)).await?;
        assert_eq!(
            alerts().await?,
            [format!("openstack-budget:{web}:2026-11:threshold-100")]
        );
    }
    Ok(())
}

/// No reading comes to a budget that is deleted or turned off, so the run resolves what it raised.
#[tokio::test]
async fn the_alerts_of_a_budget_that_is_deleted_or_turned_off_are_resolved() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let deps = deps_for(&pool).await?;
    let start = Utc
        .with_ymd_and_hms(2026, 11, 30, 23, 0, 0)
        .single()
        .ok_or("a time")?;
    let prices = json!({ "vcpuHour": 0.1, "memoryGbHour": 0.01 });
    let cloud = seed_cloud(&pool, "east", "connected", prices).await?;
    seed_inventory(&pool, cloud, start).await?;
    let kept = seed_budget(&pool, cloud, "Kept", Some("p1"), 0.1).await?;
    let deleted = seed_budget(&pool, cloud, "Deleted", Some("p1"), 0.1).await?;
    let off = seed_budget(&pool, cloud, "Off", Some("p1"), 0.1).await?;
    // Each is first on course to be passed, and then passed.
    run_at(&deps, start).await?;
    run_at(&deps, start + Duration::minutes(15)).await?;
    for (sql, budget) in [
        (r#"DELETE FROM "OpenStackBudget" WHERE "_id" = $1"#, deleted),
        (
            r#"UPDATE "OpenStackBudget" SET "isEnabled" = FALSE WHERE "_id" = $1"#,
            off,
        ),
    ] {
        sqlx::query(sql).bind(budget).execute(&pool).await?;
    }
    run_at(&deps, start + Duration::minutes(30)).await?;

    let over = |what: &str| {
        Some(format!(
            "Resolved by OneUptime: the budget that raised this alert was {what}."
        ))
    };
    for (budget, why) in [
        (kept, None),
        (deleted, over("deleted")),
        (off, over("turned off")),
    ] {
        let resolved: Vec<Option<String>> = sqlx::query_scalar(
            r#"SELECT t."rootCause" FROM "Alert" a
               LEFT JOIN "AlertStateTimeline" t
                 ON t."alertId" = a."_id" AND t."alertStateId" = $2
               WHERE a."seriesFingerprint" LIKE 'openstack-budget:' || $1 || ':%'"#,
        )
        .bind(budget.to_string())
        .bind(cloud.resolved_state)
        .fetch_all(&pool)
        .await?;
        assert_eq!(resolved, [why.clone(), why], "{budget}");
    }
    let told: Option<Value> =
        sqlx::query_scalar(r#"SELECT "alertState" FROM "OpenStackBudget" WHERE "_id" = $1"#)
            .bind(off)
            .fetch_one(&pool)
            .await?;
    assert_eq!(told, None);
    Ok(())
}

#[tokio::test]
async fn the_worker_runs_the_job_itself() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let deps = deps_for(&pool).await?;
    let cloud = seed_cloud(&pool, "east", "connected", json!({ "vcpuHour": 0.1 })).await?;
    seed_inventory(&pool, cloud, Utc::now()).await?;
    let (stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    ou_workers::register_executors(&mut registry, &deps);
    ou_domain_core::register_executors(&mut registry, &deps);
    let spec =
        find_job_spec(OPENSTACK_REFRESH_USAGE_JOB, false).ok_or("the catalog has the job")?;
    assert_eq!(spec.timeout_ms, 12 * 60 * 1000);
    let ctx = WorkerJobContext::new(
        OPENSTACK_REFRESH_USAGE_JOB,
        spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    let result = registry.resolve(spec).execute(spec, &ctx).await?;
    assert_eq!(stub.execution_count(OPENSTACK_REFRESH_USAGE_JOB), 0);
    assert_eq!(result.records_processed, 1, "{}", result.summary);
    let (read_at, snapshot) = cloud_state(&pool, cloud).await?;
    assert!(read_at.is_some());
    assert!(snapshot["readAt"].is_string());
    Ok(())
}

/// One row of `table` of `cloud`'s project, by `sql` of `$1` the row, `$2` the project, `$3` its
/// name; its id.
async fn seed_named(pool: &PgPool, cloud: Cloud, sql: &str, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .bind(id)
        .bind(cloud.project_id)
        .bind(name)
        .execute(pool)
        .await?;
    Ok(id)
}

/// An enabled owner or label rule of `cloud`'s project on a Keystone project or domain, made
/// `minutes_ago`, adding `added` to what reaches it.
async fn seed_scoped_rule(
    pool: &PgPool,
    cloud: Cloud,
    (kind, name, minutes_ago): (&str, &str, i32),
    (project, domain): (Option<&str>, Option<&str>),
    added: &[(&str, Uuid)],
) -> TestResult {
    let rule = Uuid::new_v4();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OpenStackCloud{kind}Rule" ("_id", "version", "projectId", "name",
               "isEnabled", "openStackProjectId", "openStackDomainId", "createdAt")
           VALUES ($1, 1, $2, $3, TRUE, $4, $5, NOW() - make_interval(mins => $6))"#
    )))
    .bind(rule)
    .bind(cloud.project_id)
    .bind(name)
    .bind(project)
    .bind(domain)
    .bind(minutes_ago)
    .execute(pool)
    .await?;
    for (column, id) in added {
        let (join, rule_column) = match (kind, *column) {
            ("Label", _) => (
                "OpenStackCloudLabelRuleLabelToAdd",
                "openStackCloudLabelRuleId",
            ),
            (_, "userId") => (
                "OpenStackCloudOwnerRuleOwnerUser",
                "openStackCloudOwnerRuleId",
            ),
            _ => (
                "OpenStackCloudOwnerRuleOwnerTeam",
                "openStackCloudOwnerRuleId",
            ),
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{join}" ("{rule_column}", "{column}") VALUES ($1, $2)"#
        )))
        .bind(rule)
        .bind(id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_projects_budget_alert_reaches_whoever_the_rules_on_its_project_or_domain_name(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let deps = deps_for(&pool).await?;
    let start = Utc
        .with_ymd_and_hms(2026, 11, 30, 23, 0, 0)
        .single()
        .ok_or("a time")?;
    let cloud = seed_cloud(
        &pool,
        "east",
        "connected",
        json!({ "vcpuHour": 0.1, "memoryGbHour": 0.01, "volumeGbHour": 0.001, "floatingIpHour": 0.01 }),
    )
    .await?;
    seed_inventory(&pool, cloud, start).await?;
    let web = seed_budget(&pool, cloud, "Web", Some("p1"), 0.1).await?;
    // Ana, a member of the project, and the Shop label; web (p1) is of domain d1.
    let team = seed_named(
        &pool,
        cloud,
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, $3, 'team-' || $1::text)"#,
        "Engineering",
    )
    .await?;
    let ana = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified")
           VALUES ($1, 1, 'ana@acme.test', 'Ana', 'user-' || $1::text, TRUE)"#,
    )
    .bind(ana)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(cloud.project_id)
    .bind(team)
    .bind(ana)
    .execute(&pool)
    .await?;
    let shop = seed_named(
        &pool,
        cloud,
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, $3, 'label-' || $1::text, '#6366f1')"#,
        "Shop",
    )
    .await?;
    seed_scoped_rule(
        &pool,
        cloud,
        ("Label", "Web labels", 3),
        (Some("p1"), None),
        &[("labelId", shop)],
    )
    .await?;
    seed_scoped_rule(
        &pool,
        cloud,
        ("Owner", "Engineering owners", 2),
        (None, Some("d1")),
        &[("userId", ana)],
    )
    .await?;
    // A rule on batch (p2) reaches nothing of web's budget.
    seed_scoped_rule(
        &pool,
        cloud,
        ("Owner", "Batch owners", 1),
        (Some("p2"), None),
        &[("teamId", team)],
    )
    .await?;

    run_at(&deps, start).await?;
    run_at(&deps, start + Duration::minutes(15)).await?;

    let alerts: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Alert" WHERE "projectId" = $1 AND "seriesFingerprint" LIKE $2
           ORDER BY "seriesFingerprint""#,
    )
    .bind(cloud.project_id)
    .bind(format!("openstack-budget:{web}:%"))
    .fetch_all(&pool)
    .await?;
    assert_eq!(alerts.len(), 2);
    for alert in alerts {
        let labels: Vec<Uuid> =
            sqlx::query_scalar(r#"SELECT "labelId" FROM "AlertLabel" WHERE "alertId" = $1"#)
                .bind(alert)
                .fetch_all(&pool)
                .await?;
        assert_eq!(labels, [shop]);
        let owners: Vec<(Uuid, bool)> = sqlx::query_as(
            r#"SELECT "userId", "isOwnerNotified" FROM "AlertOwnerUser"
               WHERE "alertId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(alert)
        .fetch_all(&pool)
        .await?;
        assert_eq!(owners, [(ana, false)], "Ana owns it, and is told");
        let teams: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AlertOwnerTeam" WHERE "alertId" = $1"#)
                .bind(alert)
                .fetch_one(&pool)
                .await?;
        assert_eq!(teams, 0, "nothing of batch's rule");
        let said: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT "alertFeedEventType", "feedInfoInMarkdown" FROM "AlertFeed"
               WHERE "alertId" = $1 AND "alertFeedEventType" IN ('LabelRuleExecuted', 'OwnerRuleExecuted')
               ORDER BY "alertFeedEventType""#,
        )
        .bind(alert)
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            said,
            [
                (
                    "LabelRuleExecuted".to_string(),
                    "🏷️ **OpenStack Label Rule executed:** **Web labels**\n\nAdded the following label to the alert:\n- Shop".to_string(),
                ),
                (
                    "OwnerRuleExecuted".to_string(),
                    "🛡️ **OpenStack Owner Rule executed:** **Engineering owners**\n\nAssigned the following owner to the alert:\n- 👤 Ana\n\nWhich of this is each rule's own:\n- Engineering owners: p1".to_string(),
                ),
            ]
        );
    }
    Ok(())
}
