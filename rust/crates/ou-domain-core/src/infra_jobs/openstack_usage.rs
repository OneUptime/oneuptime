//! `OpenStack:RefreshUsage` (Node's `App/FeatureSet/Workers/Jobs/OpenStack/RefreshUsage.ts`,
//! `Common/Server/Utils/OpenStack/OpenStackUsageRefresh.ts` and the reads and writes of
//! `Common/Server/Services/OpenStackProjectUsageService.ts`).
//!
//! Every quarter of an hour, for each cloud that is reporting:
//!
//! 1. what each of its projects holds now, multiplied by the time since the last reading, is added
//!    to that project's month ([`ou_openstack::usage_refresh`]),
//! 2. what the Spend page says is worked out and kept on the cloud (`spendSnapshot`), and
//! 3. its budgets are compared with what that comes to ([`super::openstack_budgets`]).
//!
//! A cloud that stopped reporting isn't read, and time it was silent isn't counted: its page says
//! how much of the month was. One cloud at a time, so one large cloud is a load on Postgres the
//! size of itself, and one that fails costs the others nothing. No cloud is started once the run's
//! deadline has passed, and the next run starts with the clouds this one did not reach
//! (`JobRotation`). A cloud's time is counted from its own last reading, so one read a run later
//! loses none of it.
//!
//! Nothing reads a metric store, and nothing writes a series. Saving is one transaction, whose
//! last statement moves the time this cloud has been read up to, and fails if it has already
//! moved: a reading that fails counts nothing, and two workers on one cloud count its time once.

use super::openstack_budgets::{evaluate_cloud_budgets, BudgetCloud};
use super::openstack_capacity::{read_capacity_rows, read_instances_on_hosts};
use crate::cloud_budgets::alerts::OPENSTACK_BUDGETS;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_openstack::js::{iso, parse_int};
use ou_openstack::price_list::{read_price_list_text, PriceList};
use ou_openstack::spend::{month_start, read_rated_by_period_text, RATED_FACTS_SQL};
use ou_openstack::usage::{
    read_usage_flavor_id, usage_day, usage_month, UsageCountGroup, UsageFlavorRow,
    UsageInstanceGroup, UsageRows, UsageStorageGroup, IMAGE_STATUS_HOLDING,
    INSTANCE_STATUSES_HOLDING_NOTHING, STORAGE_STATUSES_HOLDING_NOTHING, USAGE_DAY_ROWS_KEPT_DAYS,
    USAGE_MONTH_ROWS_KEPT_MONTHS,
};
use ou_openstack::usage_refresh::{
    comparison_of, comparison_on_failure, comparison_step, day_quantities, deletes_old_rows,
    months_to_read, read_spend_snapshot, refresh_reading, reused_waste, waste_on_failure,
    ComparisonStep, Reading, RefreshInputs, UsageDomainRow, UsagePeriodRow, UsageProjectRow,
    UsageRowWrite,
};
use ou_openstack::waste::{read_waste, WasteRow, WasteRows, WASTE_ROWS_READ};
use ou_runtime::job_failures::one_failed;
use ou_workers::execution::JobDeadline;
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The job's name, as Node's `RunCron` knows it.
pub const OPENSTACK_REFRESH_USAGE_JOB: &str = "OpenStack:RefreshUsage";

/// How many rows one statement writes (`WRITE_BATCH_SIZE`).
const WRITE_BATCH_SIZE: usize = 500;
/// How many rows one read of a period brings (`READ_BATCH_SIZE`).
const READ_BATCH_SIZE: i64 = 2000;
/// How many rows one statement removes (`DELETE_BATCH_SIZE`).
const DELETE_BATCH_SIZE: i64 = 5000;
/// Keystone's names fit, and a column's length is the longest anything else could send
/// (`LONGEST_TEXT`).
const LONGEST_TEXT: usize = 100;

/// The columns a reading writes, and their types in `jsonb_to_recordset` (`WRITE_COLUMNS`).
const WRITE_COLUMNS: [(&str, &str); 17] = [
    ("openStackProjectId", "text"),
    ("period", "text"),
    ("name", "text"),
    ("domainId", "text"),
    ("domainName", "text"),
    ("quantities", "jsonb"),
    ("vcpuHours", "numeric"),
    ("memoryGbHours", "numeric"),
    ("volumeGbHours", "numeric"),
    ("floatingIpHours", "numeric"),
    ("estimatedCost", "numeric"),
    ("lastMonthCost", "numeric"),
    ("onCourseFor", "numeric"),
    ("growth", "numeric"),
    ("costSource", "text"),
    ("unpricedLineCount", "integer"),
    ("sortValue", "numeric"),
];

/// What a run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageRun {
    /// The clouds whose reading was saved.
    pub refreshed: u64,
    /// The clouds another worker had read first, whose reading counted nothing.
    pub read_elsewhere: u64,
    /// The clouds a run started and could not finish, each with why.
    pub failed: Vec<String>,
    /// The clouds reporting.
    pub clouds: usize,
}

impl UsageRun {
    /// The run's summary.
    pub fn summary(&self) -> String {
        let mut summary = format!(
            "Read the usage of {} of {} reporting OpenStack cloud(s).",
            self.refreshed, self.clouds
        );
        if self.read_elsewhere > 0 {
            summary.push_str(&format!(
                " {} had been read by another run first, and counted nothing twice.",
                self.read_elsewhere
            ));
        }
        if !self.failed.is_empty() {
            summary.push_str(&format!(
                " {} could not be read: {}",
                self.failed.len(),
                self.failed.join("; ")
            ));
        }
        summary
    }
}

/// A cloud that is reporting.
#[derive(Debug, Clone)]
struct ReportingCloud {
    id: Uuid,
    project_id: Option<Uuid>,
    name: Option<String>,
    usage_read_at: Option<DateTime<Utc>>,
    spend_snapshot: Option<Value>,
    price_list: Option<String>,
}

/// `OneUptimeDate.getCurrentDate()`: now, to the millisecond, as a JavaScript date holds it, so
/// the time a reading is saved at reads back as the one it counted to.
pub fn now_to_the_millisecond() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_millis(now.timestamp_millis()).unwrap_or(now)
}

/// `OpenStack:RefreshUsage`: every cloud that is reporting, from just after where the last run
/// stopped, until `deadline`. `now` is asked once a cloud, as Node asked it. The alerts of budgets
/// that are gone or off are resolved first: no reading comes to them.
pub async fn run_openstack_refresh_usage(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: impl Fn() -> DateTime<Utc>,
) -> Result<UsageRun, sqlx::Error> {
    OPENSTACK_BUDGETS.resolve_unchecked_alerts(deps, None).await;
    let clouds: Vec<ReportingCloud> = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "usageReadAt", "spendSnapshot",
                  "priceList"::text AS "priceList"
           FROM "OpenStackCloud"
           WHERE "otelCollectorStatus" = 'connected' AND "deletedAt" IS NULL"#,
    )
    .fetch_all(&deps.pool)
    .await?
    .into_iter()
    .map(|row| -> Result<ReportingCloud, sqlx::Error> {
        Ok(ReportingCloud {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            name: row.try_get("name")?,
            usage_read_at: row.try_get("usageReadAt")?,
            spend_snapshot: row.try_get("spendSnapshot")?,
            price_list: row.try_get("priceList")?,
        })
    })
    .collect::<Result<_, _>>()?;

    let mut run = UsageRun {
        clouds: clouds.len(),
        ..UsageRun::default()
    };
    let cursor = read_cursor(deps.cache.as_ref(), OPENSTACK_REFRESH_USAGE_JOB).await;
    let ordered = order_for_rotation(
        clouds,
        |cloud| Some(cloud.id.to_string()),
        cursor.as_deref(),
    );
    let mut rotation = RotationRun::new(deps.cache.as_ref(), OPENSTACK_REFRESH_USAGE_JOB);
    for (key, cloud) in &ordered {
        if !rotation.begin(key, deadline).await {
            break;
        }
        let Some(project_id) = cloud.project_id else {
            continue;
        };
        let now = now();
        let price_list = cloud.price_list.as_deref().and_then(read_price_list_text);
        let refreshed = refresh_cloud(
            &deps.pool,
            CloudReading {
                project_id,
                cloud_id: cloud.id,
                last_read_at: cloud.usage_read_at,
                previous: read_spend_snapshot(cloud.spend_snapshot.as_ref()),
                price_list: price_list.as_ref(),
                now,
            },
        )
        .await;
        match refreshed {
            Ok((reading, true)) => {
                run.refreshed += 1;
                // The reading is saved; a budget read that fails is the cloud's trouble all the same.
                let checked = evaluate_cloud_budgets(
                    deps,
                    &BudgetCloud {
                        project_id,
                        cloud_id: cloud.id,
                        cloud_name: cloud.name.clone().unwrap_or_default(),
                    },
                    &reading,
                    now,
                )
                .await;
                if let Err(error) = checked {
                    tracing::error!("{OPENSTACK_REFRESH_USAGE_JOB}: cloud {}: {error}", cloud.id);
                    one_failed("OpenStack clouds", &error);
                    run.failed.push(format!("cloud {}: {error}", cloud.id));
                }
            }
            Ok((_, false)) => run.read_elsewhere += 1,
            Err(error) => {
                tracing::error!("{OPENSTACK_REFRESH_USAGE_JOB}: cloud {}: {error}", cloud.id);
                one_failed("OpenStack clouds", &error);
                run.failed.push(format!("cloud {}: {error}", cloud.id));
            }
        }
    }
    rotation.finish(ordered.len());
    Ok(run)
}

/// What one cloud's reading starts from.
#[derive(Debug, Clone, Copy)]
pub struct CloudReading<'a> {
    /// Its project.
    pub project_id: Uuid,
    /// The cloud.
    pub cloud_id: Uuid,
    /// When it was read up to.
    pub last_read_at: Option<DateTime<Utc>>,
    /// Its last snapshot.
    pub previous: Option<&'a Value>,
    /// Its price list.
    pub price_list: Option<&'a PriceList>,
    /// Now.
    pub now: DateTime<Utc>,
}

/// `OpenStackUsageRefresh.refresh`: one cloud read, worked out and saved; the reading, and
/// whether it was saved (not, when another worker had read the cloud first).
pub async fn refresh_cloud(
    pool: &PgPool,
    cloud: CloudReading<'_>,
) -> Result<(Reading, bool), String> {
    let CloudReading {
        project_id,
        cloud_id,
        last_read_at,
        previous,
        price_list,
        now,
    } = cloud;
    let usage_rows = read_usage_rows(pool, project_id, cloud_id)
        .await
        .map_err(|error| format!("what its projects hold could not be read: {error}"))?;
    let (projects, domains) = read_usage_projects(pool, project_id, cloud_id)
        .await
        .map_err(|error| format!("its projects could not be read: {error}"))?;
    let mut stored = Vec::new();
    for month in months_to_read(last_read_at, now) {
        let rows = read_period_rows(pool, project_id, cloud_id, &month)
            .await
            .map_err(|error| format!("its usage of {month} could not be read: {error}"))?;
        stored.push((month, rows));
    }
    let comparison = read_comparison(pool, cloud).await;
    let waste = match reused_waste(previous, now) {
        Some(kept) => kept,
        None => match read_waste_findings(pool, cloud, &usage_rows).await {
            Ok(findings) => findings,
            Err(error) => {
                tracing::warn!(
                    "OpenStack cloud {cloud_id}: what could be reclaimed could not be read: {error}"
                );
                waste_on_failure(previous)
            }
        },
    };

    let reading = refresh_reading(&RefreshInputs {
        last_read_at,
        previous,
        price_list,
        now,
        usage_rows: &usage_rows,
        projects: &projects,
        domains: &domains,
        stored: &stored,
        comparison,
        waste,
    });

    let was_saved = save_reading(
        pool,
        project_id,
        cloud_id,
        &reading.writes,
        last_read_at,
        now,
        &reading.snapshot,
    )
    .await
    .map_err(|error| format!("its reading could not be saved: {error}"))?;

    if was_saved && deletes_old_rows(last_read_at, now) {
        // Old rows cost space and nothing else, and the next day tries again.
        if let Err(error) = delete_old_rows(pool, project_id, cloud_id, now).await {
            tracing::warn!(
                "OpenStack cloud {cloud_id}: its old usage could not be removed: {error}"
            );
        }
    }
    Ok((reading, was_saved))
}

/// `getComparison`: this month's full days against the same days last month, read where the last
/// snapshot's no longer stands. A read that fails leaves the last one.
async fn read_comparison(pool: &PgPool, cloud: CloudReading<'_>) -> Value {
    let days = match comparison_step(cloud.previous, cloud.price_list, cloud.now) {
        ComparisonStep::NoFullDay => return Value::Null,
        ComparisonStep::Reuse(comparison) => return comparison,
        ComparisonStep::Read(days) => days,
    };
    let read = |period: String| async move {
        read_period_rows(pool, cloud.project_id, cloud.cloud_id, &period)
            .await
            .map(|rows| day_quantities(&rows))
    };
    // Last month's first: a cloud in its first month has none, and is saved reading this month's.
    let compared = async {
        let Some(last_month) = read(days.last_month_through_day.clone()).await? else {
            return Ok(Value::Null);
        };
        let Some(this_month) = read(days.through_day.clone()).await? else {
            return Ok(Value::Null);
        };
        Ok::<Value, sqlx::Error>(
            serde_json::to_value(comparison_of(
                &days,
                &this_month,
                &last_month,
                cloud.price_list,
            ))
            .unwrap_or(Value::Null),
        )
    };
    match compared.await {
        Ok(comparison) => comparison,
        Err(error) => {
            tracing::warn!(
                "OpenStack cloud {}: this month against last could not be read: {error}",
                cloud.cloud_id
            );
            comparison_on_failure(cloud.previous)
        }
    }
}

/// `readWaste`: the rows the rules could name, the hypervisors and flavors, and the instances by
/// host, read; then the rules. The findings, and when they were read.
async fn read_waste_findings(
    pool: &PgPool,
    cloud: CloudReading<'_>,
    usage_rows: &UsageRows,
) -> Result<(Value, Value), sqlx::Error> {
    let rows = read_waste_rows(pool, cloud.project_id, cloud.cloud_id).await?;
    let capacity = read_capacity_rows(pool, cloud.project_id, cloud.cloud_id).await?;
    let instances = read_instances_on_hosts(pool, cloud.project_id, cloud.cloud_id).await?;
    let findings = read_waste(
        &rows,
        &capacity,
        instances.as_deref(),
        usage_rows,
        cloud.price_list,
        cloud.now,
    );
    Ok((
        serde_json::to_value(findings).unwrap_or(Value::Null),
        Value::String(iso(cloud.now)),
    ))
}

/// `Number(text) || 0` of a count or a sum Postgres wrote as text.
fn number_of(text: Option<String>) -> f64 {
    text.as_deref()
        .and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|number| number.is_finite())
        .unwrap_or(0.0)
}

/// `Number.parseInt(text, 10) || 0` of a count Postgres wrote as text.
fn count_of(text: Option<String>) -> f64 {
    let count = parse_int(text.as_deref().unwrap_or(""));
    if count.is_nan() {
        0.0
    } else {
        count
    }
}

/// `owned(kind)`: a kind's rows of the cloud that a project holds.
fn owned(kind: &str) -> String {
    format!(
        r#""projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = '{kind}'
        AND "deletedAt" IS NULL AND "openStackProjectId" IS NOT NULL"#
    )
}

/// `getUsageRows`: what the inventory says each project holds now. Six statements, however many
/// instances there are: the first is the one that reads every instance's row.
pub async fn read_usage_rows(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
) -> Result<UsageRows, sqlx::Error> {
    let holding_nothing = |statuses: &[&str]| -> Vec<String> {
        statuses
            .iter()
            .map(|status| (*status).to_string())
            .collect()
    };
    let instances = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "openStackProjectId", "regionName", "facts"->>'flavorId' AS "flavorId", "status",
                  COUNT(*)::text AS "count"
           FROM "OpenStackResource"
           WHERE {}
             AND "hypervisorName" IS NOT NULL
             AND COALESCE("status", '') <> ALL($3::text[])
           GROUP BY "openStackProjectId", "regionName", "facts"->>'flavorId', "status""#,
        owned("Instance")
    )))
    .bind(project_id)
    .bind(cloud_id)
    .bind(holding_nothing(&INSTANCE_STATUSES_HOLDING_NOTHING))
    .fetch_all(pool)
    .await?
    .iter()
    .map(|row| -> Result<UsageInstanceGroup, sqlx::Error> {
        Ok(UsageInstanceGroup {
            open_stack_project_id: row.try_get("openStackProjectId")?,
            region_name: row.try_get("regionName")?,
            flavor_id: row.try_get("flavorId")?,
            status: row.try_get("status")?,
            count: count_of(row.try_get("count")?),
        })
    })
    .collect::<Result<Vec<_>, _>>()?;

    let flavors = sqlx::query(
        r#"SELECT "externalId", "regionName", "name", "vcpuCapacity",
                  "memoryCapacityBytes"::text AS "memoryCapacityBytes"
           FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Flavor' AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|row| -> Result<UsageFlavorRow, sqlx::Error> {
        let region_name: Option<String> = row.try_get("regionName")?;
        let external_id: String = row.try_get("externalId")?;
        let memory: Option<String> = row.try_get("memoryCapacityBytes")?;
        Ok(UsageFlavorRow {
            flavor_id: read_usage_flavor_id(&external_id, region_name.as_deref()),
            region_name,
            name: row.try_get("name")?,
            vcpus: row
                .try_get::<Option<i32>, _>("vcpuCapacity")?
                .map(f64::from),
            memory_bytes: memory.map(|text| text.parse::<f64>().unwrap_or(f64::NAN)),
        })
    })
    .collect::<Result<Vec<_>, _>>()?;

    /// What a storage read's condition binds as `$3`.
    enum Status {
        /// One status (`"status" = $3`).
        Is(&'static str),
        /// Statuses it is none of (`<> ALL($3::text[])`).
        NoneOf(Vec<String>),
    }
    async fn storage(
        pool: &PgPool,
        project_id: Uuid,
        cloud_id: Uuid,
        kind: &str,
        condition: &str,
        status: Status,
        group_by_type: bool,
    ) -> Result<Vec<UsageStorageGroup>, sqlx::Error> {
        let kind_column = r#""facts"->>'volumeType'"#;
        let query = format!(
            r#"SELECT "openStackProjectId", {}
                      COALESCE(SUM("diskCapacityBytes"), 0)::text AS "bytes"
               FROM "OpenStackResource"
               WHERE {} AND {condition}
               GROUP BY "openStackProjectId"{}"#,
            if group_by_type {
                format!(r#"{kind_column} AS "type","#)
            } else {
                String::new()
            },
            owned(kind),
            if group_by_type {
                format!(", {kind_column}")
            } else {
                String::new()
            },
        );
        let statement = sqlx::query(sqlx::AssertSqlSafe(query))
            .bind(project_id)
            .bind(cloud_id);
        let statement = match status {
            Status::Is(status) => statement.bind(status),
            Status::NoneOf(statuses) => statement.bind(statuses),
        };
        statement
            .fetch_all(pool)
            .await?
            .iter()
            .map(|row| -> Result<UsageStorageGroup, sqlx::Error> {
                Ok(UsageStorageGroup {
                    open_stack_project_id: row.try_get("openStackProjectId")?,
                    kind: if group_by_type {
                        row.try_get("type")?
                    } else {
                        None
                    },
                    bytes: number_of(row.try_get("bytes")?),
                })
            })
            .collect()
    }
    let not_holding_nothing = r#"COALESCE("status", '') <> ALL($3::text[])"#;
    let volumes = storage(
        pool,
        project_id,
        cloud_id,
        "Volume",
        not_holding_nothing,
        Status::NoneOf(holding_nothing(&STORAGE_STATUSES_HOLDING_NOTHING)),
        true,
    )
    .await?;

    let floating_ips = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "openStackProjectId", COUNT(*)::text AS "count"
           FROM "OpenStackResource"
           WHERE {}
           GROUP BY "openStackProjectId""#,
        owned("FloatingIp")
    )))
    .bind(project_id)
    .bind(cloud_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|row| -> Result<UsageCountGroup, sqlx::Error> {
        Ok(UsageCountGroup {
            open_stack_project_id: row.try_get("openStackProjectId")?,
            count: count_of(row.try_get("count")?),
        })
    })
    .collect::<Result<Vec<_>, _>>()?;

    let images = storage(
        pool,
        project_id,
        cloud_id,
        "Image",
        r#""status" = $3"#,
        Status::Is(IMAGE_STATUS_HOLDING),
        false,
    )
    .await?;
    let snapshots = storage(
        pool,
        project_id,
        cloud_id,
        "Snapshot",
        not_holding_nothing,
        Status::NoneOf(holding_nothing(&STORAGE_STATUSES_HOLDING_NOTHING)),
        false,
    )
    .await?;

    Ok(UsageRows {
        instances,
        flavors,
        volumes,
        floating_ips,
        images,
        snapshots,
    })
}

/// `getUsageProjects`: the names a project's row keeps, and what CloudKitty last rated it, where a
/// probe has read that; and the domains' names.
pub async fn read_usage_projects(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
) -> Result<(Vec<UsageProjectRow>, Vec<UsageDomainRow>), sqlx::Error> {
    let projects = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "externalId", "name", "facts"->>'domainId' AS "domainId",
                  ({RATED_FACTS_SQL})::text AS "rated"
           FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Project' AND "deletedAt" IS NULL"#
    )))
    .bind(project_id)
    .bind(cloud_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|row| -> Result<UsageProjectRow, sqlx::Error> {
        let rated: Option<String> = row.try_get("rated")?;
        Ok(UsageProjectRow {
            open_stack_project_id: row.try_get("externalId")?,
            name: row.try_get("name")?,
            domain_id: row.try_get("domainId")?,
            rated: read_rated_by_period_text(rated.as_deref()),
        })
    })
    .collect::<Result<Vec<_>, _>>()?;
    let domains = sqlx::query(
        r#"SELECT "externalId", "name"
           FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Domain' AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|row| -> Result<UsageDomainRow, sqlx::Error> {
        Ok(UsageDomainRow {
            domain_id: row.try_get("externalId")?,
            name: row.try_get("name")?,
        })
    })
    .collect::<Result<Vec<_>, _>>()?;
    Ok((projects, domains))
}

/// `getPeriodRows`: every project's row of one period, a page at a time so one statement never
/// carries them all. Its quantities are read from their text, key by key in the order Postgres
/// keeps them, as Node read them.
pub async fn read_period_rows(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    period: &str,
) -> Result<Vec<UsagePeriodRow>, sqlx::Error> {
    let mut rows = Vec::new();
    let mut after = String::new();
    loop {
        let page = sqlx::query(
            r#"SELECT "openStackProjectId", "name", "domainId", "domainName",
                      "quantities"::text AS "quantities"
               FROM "OpenStackProjectUsage"
               WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "period" = $3
                 AND "deletedAt" IS NULL AND "openStackProjectId" > $4
               ORDER BY "openStackProjectId" ASC
               LIMIT $5"#,
        )
        .bind(project_id)
        .bind(cloud_id)
        .bind(period)
        .bind(&after)
        .bind(READ_BATCH_SIZE)
        .fetch_all(pool)
        .await?;
        let count = page.len();
        for row in &page {
            let quantities: Option<String> = row.try_get("quantities")?;
            rows.push(UsagePeriodRow {
                open_stack_project_id: row.try_get("openStackProjectId")?,
                name: row.try_get("name")?,
                domain_id: row.try_get("domainId")?,
                domain_name: row.try_get("domainName")?,
                quantities: quantities
                    .and_then(|text| serde_json::from_str(&text).ok())
                    .unwrap_or_default(),
            });
        }
        if i64::try_from(count).unwrap_or(i64::MAX) < READ_BATCH_SIZE {
            return Ok(rows);
        }
        match rows.last() {
            Some(last) => after.clone_from(&last.open_stack_project_id),
            None => return Ok(rows),
        }
    }
}

/// `toText`: a name cut to what its column holds, and none for no name. Cut by UTF-16 units, as
/// JavaScript's `slice` cuts, though never through a character.
fn to_text(value: Option<&str>) -> Option<String> {
    let value = value.filter(|value| !value.is_empty())?;
    let mut units = 0;
    let mut kept = String::new();
    for character in value.chars() {
        units += character.len_utf16();
        if units > LONGEST_TEXT {
            break;
        }
        kept.push(character);
    }
    Some(kept)
}

/// `saveReading`: what a reading adds, and the time it has read up to, or neither. False when this
/// cloud's reading had already moved on, because another worker got there first: nothing's been
/// counted twice.
pub async fn save_reading(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    rows: &[UsageRowWrite],
    last_read_at: Option<DateTime<Utc>>,
    read_at: DateTime<Utc>,
    snapshot: &Value,
) -> Result<bool, sqlx::Error> {
    let names: Vec<String> = WRITE_COLUMNS
        .iter()
        .map(|(name, _)| format!(r#""{name}""#))
        .collect();
    let types = WRITE_COLUMNS
        .iter()
        .map(|(name, kind)| format!(r#""{name}" {kind}"#))
        .collect::<Vec<_>>()
        .join(", ");
    let updates = WRITE_COLUMNS
        .iter()
        .filter(|(name, _)| *name != "openStackProjectId" && *name != "period")
        .map(|(name, _)| format!(r#""{name}" = EXCLUDED."{name}""#))
        .collect::<Vec<_>>()
        .join(", ");
    let insert = format!(
        r#"INSERT INTO "OpenStackProjectUsage" ("projectId", "openStackCloudId", "version", {names},
               "createdByActorType")
           SELECT $1::uuid, $2::uuid, 1, {names}, 'System'
           FROM jsonb_to_recordset($3::jsonb) AS row({types})
           ON CONFLICT ("projectId", "openStackCloudId", "period", "openStackProjectId")
           DO UPDATE SET {updates}, "updatedAt" = now()"#,
        names = names.join(", "),
    );

    let mut transaction = pool.begin().await?;
    for batch in rows.chunks(WRITE_BATCH_SIZE) {
        let batch: Vec<Value> = batch
            .iter()
            .map(|row| {
                let mut value = serde_json::to_value(row).unwrap_or(Value::Null);
                if let Some(record) = value.as_object_mut() {
                    for (key, text) in [
                        ("name", &row.name),
                        ("domainId", &row.domain_id),
                        ("domainName", &row.domain_name),
                    ] {
                        record.insert(
                            key.to_string(),
                            to_text(text.as_deref()).map_or(Value::Null, Value::String),
                        );
                    }
                }
                value
            })
            .collect();
        sqlx::query(sqlx::AssertSqlSafe(insert.as_str()))
            .bind(project_id)
            .bind(cloud_id)
            .bind(Value::Array(batch).to_string())
            .execute(&mut *transaction)
            .await?;
    }
    let updated = sqlx::query(
        r#"UPDATE "OpenStackCloud"
           SET "usageReadAt" = $1, "spendSnapshot" = $2::jsonb, "updatedAt" = now()
           WHERE "_id" = $3 AND "projectId" = $4
             AND "usageReadAt" IS NOT DISTINCT FROM $5
           RETURNING "_id""#,
    )
    .bind(read_at)
    .bind(snapshot.to_string())
    .bind(cloud_id)
    .bind(project_id)
    .bind(last_read_at)
    .fetch_all(&mut *transaction)
    .await?;
    if updated.len() != 1 {
        transaction.rollback().await?;
        return Ok(false);
    }
    transaction.commit().await?;
    Ok(true)
}

/// `deleteOldRows`: what's older than anyone reads, in small statements so a large cloud's month
/// going never holds a long transaction. A day's rows go after 62 days and a month's after 13
/// months.
pub async fn delete_old_rows(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let oldest_day = usage_day(now - ChronoDuration::days(USAGE_DAY_ROWS_KEPT_DAYS));
    let oldest_month = usage_month(month_start(
        now,
        -i32::try_from(USAGE_MONTH_ROWS_KEPT_MONTHS - 1).unwrap_or(12),
    ));
    let mut deleted = 0;
    for period in [oldest_day, oldest_month] {
        loop {
            let affected = sqlx::query(
                r#"DELETE FROM "OpenStackProjectUsage"
                   WHERE "_id" IN (
                     SELECT "_id" FROM "OpenStackProjectUsage"
                     WHERE "projectId" = $1 AND "openStackCloudId" = $2
                       AND LENGTH("period") = $3 AND "period" < $4
                     LIMIT $5
                   )"#,
            )
            .bind(project_id)
            .bind(cloud_id)
            .bind(i32::try_from(period.len()).unwrap_or(i32::MAX))
            .bind(&period)
            .bind(DELETE_BATCH_SIZE)
            .execute(pool)
            .await?
            .rows_affected();
            deleted += affected;
            if i64::try_from(affected).unwrap_or(i64::MAX) < DELETE_BATCH_SIZE {
                break;
            }
        }
    }
    Ok(deleted)
}

/// One row the waste rules read.
fn waste_row(row: &sqlx::postgres::PgRow) -> Result<WasteRow, sqlx::Error> {
    let at = |column: &str| -> Result<Option<i64>, sqlx::Error> {
        Ok(row
            .try_get::<Option<DateTime<Utc>>, _>(column)?
            .map(|at| at.timestamp_millis()))
    };
    Ok(WasteRow {
        external_id: row.try_get("externalId")?,
        name: row.try_get("name")?,
        region_name: row.try_get("regionName")?,
        open_stack_project_id: row.try_get("openStackProjectId")?,
        status: row.try_get("status")?,
        state_changed_at: at("stateChangedAt")?,
        created_at: at("createdAt")?,
        // `Number` of the text the driver gives a bigint, and 0 of none.
        disk_capacity_bytes: Some(
            row.try_get::<Option<i64>, _>("diskCapacityBytes")?
                .map_or(0.0, |bytes| bytes as f64),
        ),
        facts: row.try_get("facts")?,
    })
}

/// `getWasteRows`: what the waste rules read: the rows each could name, oldest first, and what
/// says an image is in use. Hourly, because it's a read of every instance's row. The rules
/// themselves decide (`OpenStackWaste`); these statements only keep them from reading what could
/// never be named.
pub async fn read_waste_rows(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
) -> Result<WasteRows, sqlx::Error> {
    let limit = i64::try_from(WASTE_ROWS_READ).unwrap_or(5000);
    let read = |kind: &'static str, status: Option<&'static str>| async move {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "externalId", "name", "regionName", "openStackProjectId", "status",
                      "stateChangedAt", "createdAt", "diskCapacityBytes", "facts"
               FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = '{kind}'
                 AND "deletedAt" IS NULL {}
               ORDER BY COALESCE("stateChangedAt", "createdAt") ASC
               LIMIT $3"#,
            status.map_or(String::new(), |status| format!(
                r#"AND "status" = '{status}'"#
            ))
        )))
        .bind(project_id)
        .bind(cloud_id)
        .bind(limit)
        .fetch_all(pool)
        .await?
        .iter()
        .map(waste_row)
        .collect::<Result<Vec<_>, _>>()
    };
    let images_of = |kind: &'static str, not_saying: &'static str| async move {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "facts"->>'imageId' AS "imageId",
                      COUNT(*) FILTER (WHERE {not_saying})::text AS "notSaying"
               FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "openStackCloudId" = $2
                 AND "kind" = '{kind}' AND "deletedAt" IS NULL
               GROUP BY "facts"->>'imageId'"#
        )))
        .bind(project_id)
        .bind(cloud_id)
        .fetch_all(pool)
        .await?
        .iter()
        .map(|row| -> Result<(Option<String>, f64), sqlx::Error> {
            Ok((row.try_get("imageId")?, count_of(row.try_get("notSaying")?)))
        })
        .collect::<Result<Vec<_>, _>>()
    };
    let instance_images = images_of("Instance", r#"NOT jsonb_exists("facts", 'imageId')"#).await?;
    let volume_images = images_of(
        "Volume",
        r#""facts"->>'isBootable' = 'true' AND NOT jsonb_exists("facts", 'imageId')"#,
    )
    .await?;
    let snapshot_count: Option<String> = sqlx::query_scalar(
        r#"SELECT COUNT(*)::text AS "count" FROM (
             SELECT 1 FROM "OpenStackResource"
             WHERE "projectId" = $1 AND "openStackCloudId" = $2
               AND "kind" = 'Snapshot' AND "deletedAt" IS NULL
             LIMIT 1
           ) AS "any""#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .fetch_one(pool)
    .await?;
    let not_saying =
        |rows: &[(Option<String>, f64)]| rows.iter().map(|(_, count)| count).sum::<f64>();
    Ok(WasteRows {
        volumes: read("Volume", Some("available")).await?,
        floating_ips: read("FloatingIp", None).await?,
        instances: read("Instance", Some("SHUTOFF")).await?,
        images: read("Image", Some("active")).await?,
        snapshots: read("Snapshot", Some("available")).await?,
        instances_not_saying: not_saying(&instance_images) + not_saying(&volume_images),
        instance_image_ids: instance_images.into_iter().map(|(id, _)| id).collect(),
        volume_image_ids: volume_images.into_iter().map(|(id, _)| id).collect(),
        snapshot_row_count: count_of(snapshot_count),
    })
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use chrono::Datelike as _;
    use ou_workers::execution::{DeadlineReason, JobDeadline};
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration as StdDuration;

    #[tokio::test]
    async fn openstack_usage_summary_refresh_and_runner_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. UsageRun::summary all branches + now_to_the_millisecond
        let run = UsageRun {
            clouds: 3,
            refreshed: 1,
            read_elsewhere: 1,
            failed: vec!["cloud x: boom".into()],
        };
        let summary = run.summary();
        assert!(summary.contains("1 of 3"));
        assert!(summary.contains("another run first"));
        assert!(summary.contains("1 could not be read"));
        assert_eq!(
            now_to_the_millisecond().timestamp_subsec_nanos() % 1_000_000,
            0
        );

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let cloud_id = Uuid::new_v4();
        // A month's first day has no full day to compare: the day before it then.
        let now = match now_to_the_millisecond() {
            now if now.day() == 1 => now - chrono::Duration::days(1),
            now => now,
        };
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'OSUsage', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("osu-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OpenStackCloud" (
                   "_id", "projectId", "name", "slug", "otelCollectorStatus",
                   "usageReadAt", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'Prod OS', $3, 'connected', $4, NOW(), NOW(), 1)"#,
        )
        .bind(cloud_id)
        .bind(pid)
        .bind(format!("osc-{}", cloud_id.simple()))
        .bind(now - chrono::Duration::days(2))
        .execute(&pool)
        .await?;

        // Seed OpenStackResource rows across Project, Instance, Volume, Image, Snapshot, FloatingIp
        for (kind, ext_id, status, facts) in [
            (
                "Project",
                "os-proj-1",
                "active",
                json!({"domainId": "dom-1"}),
            ),
            (
                "Instance",
                "inst-1",
                "SHUTOFF",
                json!({"vcpus": 4, "ramMb": 8192, "imageId": "img-1", "flavorName": "m1.large"}),
            ),
            (
                "Volume",
                "vol-1",
                "available",
                json!({"sizeGb": 50, "isBootable": true}),
            ),
            ("Image", "img-1", "active", json!({"sizeBytes": 1073741824})),
            ("Snapshot", "snap-1", "available", json!({"sizeGb": 20})),
            ("FloatingIp", "fip-1", "DOWN", json!({})),
        ] {
            sqlx::query(
                r#"INSERT INTO "OpenStackResource" (
                       "_id", "projectId", "openStackCloudId", "kind", "externalId",
                       "name", "status", "openStackProjectId", "facts", "lastSeenAt",
                       "createdAt", "updatedAt", "version"
                   ) VALUES ($1, $2, $3, $4, $5, $5, $6, 'os-proj-1', $7, NOW(), NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(cloud_id)
            .bind(kind)
            .bind(ext_id)
            .bind(status)
            .bind(facts)
            .execute(&pool)
            .await?;
        }

        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(100));
        let deps = ExecutorDeps::new(pool.clone(), service, cache);

        // Expired deadline stops before refreshing any cloud
        let expired = JobDeadline::with_timeout(StdDuration::from_secs(10));
        expired.end(DeadlineReason::Timeout("test".into()));
        let stopped = run_openstack_refresh_usage(&deps, &expired, || now).await?;
        assert_eq!(stopped.refreshed, 0);

        // Seed last-month & this-month through-day OpenStackProjectUsage so read_comparison compares both months!
        let ComparisonStep::Read(cmp_days) = comparison_step(None, None, now) else {
            return Err("expected comparison days".into());
        };
        for period in [&cmp_days.last_month_through_day, &cmp_days.through_day] {
            sqlx::query(
                r#"INSERT INTO "OpenStackProjectUsage" (
                       "_id", "projectId", "openStackCloudId", "openStackProjectId", "period",
                       "name", "quantities", "createdAt", "updatedAt", "version"
                   ) VALUES (
                       $1, $2, $3, 'os-proj-1', $4, 'Proj One',
                       '{"vcpuHours": 12, "memoryGbHours": 24, "volumeGbHours": 100}'::jsonb,
                       NOW(), NOW(), 1
                   )"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(cloud_id)
            .bind(period)
            .execute(&pool)
            .await?;
        }

        // Live run refreshes cloud, writes OpenStackProjectUsage, evaluates waste + comparison + budgets
        let live_deadline = JobDeadline::with_timeout(StdDuration::from_secs(30));
        let res = run_openstack_refresh_usage(&deps, &live_deadline, || now).await?;
        assert_eq!(res.clouds, 1);
        assert_eq!(res.refreshed, 1);

        // Closed pool exercises read_comparison failure fallback (comparison_on_failure)
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let cmp_fallback = read_comparison(
            &closed,
            CloudReading {
                project_id: pid,
                cloud_id,
                last_read_at: None,
                previous: None,
                price_list: None,
                now,
            },
        )
        .await;
        assert!(cmp_fallback.is_null());

        // Second refresh with stale last_read_at hits was_saved = false (read_elsewhere path)
        let (_, saved_again) = refresh_cloud(
            &pool,
            CloudReading {
                project_id: pid,
                cloud_id,
                last_read_at: Some(now - chrono::Duration::days(5)),
                previous: None,
                price_list: None,
                now: now + chrono::Duration::minutes(5),
            },
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(!saved_again);
        Ok(())
    }
}
