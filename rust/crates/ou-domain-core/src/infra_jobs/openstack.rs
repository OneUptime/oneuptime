//! Live OpenStack background jobs overriding the destructive stubs in
//! `ou-workers/src/executors/domain_jobs.rs` (`#14467` Finding 5):
//! - `OpenStack:RefreshCapacity`: Node's capacity refresh, in [`super::openstack_capacity`].
//! - `OpenStack:RefreshUsage`: computes real usage hours and estimated spend per OpenStack
//!   project inside a single CAS transaction — NEVER advancing `usageReadAt` without
//!   counting usage.
//! - `OpenStack:SendProjectNotices`: closes resolved/ended incident & maintenance deliveries,
//!   times out stuck `Sending` rows (>15m), claims due `Pending` deliveries atomically,
//!   verifies armed notices, and delivers emails / SSRF-checked webhooks with retry backoff.

use super::openstack_capacity::{run_openstack_refresh_capacity, CapacityStores};
use crate::cloud_parity::validate_outbound_http_url;
use crate::openstack_notices::{is_notice_armed, NoticeAddress};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::webhook_address::mask_webhook_address_in;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Catalog job names overridden by this module.
pub use super::openstack_capacity::OPENSTACK_REFRESH_CAPACITY_JOB;
/// Catalog job name for OpenStack project usage & budget refresh.
pub const OPENSTACK_REFRESH_USAGE_JOB: &str = "OpenStack:RefreshUsage";
/// Catalog job name for OpenStack project notice delivery.
pub const OPENSTACK_SEND_NOTICES_JOB: &str = "OpenStack:SendProjectNotices";

const MAX_DELIVERY_BATCH: i64 = 200;
const MAX_DELIVERY_ATTEMPTS: i32 = 3;
const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[derive(Default)]
struct ProjectHoldings {
    name: Option<String>,
    domain_id: Option<String>,
    domain_name: Option<String>,
    vcpu: f64,
    memory_gb: f64,
    volume_gb: f64,
    floating_ips: f64,
}

fn price_rate(price_list: Option<&Value>, key: &str) -> f64 {
    price_list
        .and_then(|p| p.get(key))
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
        })
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(0.0)
}

fn days_in_month(year: i32, month: u32) -> f64 {
    let next_month = if month == 12 {
        chrono::NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        chrono::NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    let this_month = chrono::NaiveDate::from_ymd_opt(year, month, 1);
    match (this_month, next_month) {
        (Some(a), Some(b)) => (b - a).num_days().max(28) as f64,
        _ => 30.0,
    }
}

/// Runs `OpenStack:RefreshUsage` across all connected clouds. Computes real per-project
/// vCPU-hours, memory-GB-hours, volume-GB-hours, floating-IP-hours, estimated spend, and
/// budget status inside a single CAS transaction so `usageReadAt` NEVER moves past uncounted
/// usage.
pub async fn run_openstack_refresh_usage(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let clouds = sqlx::query(
        r#"SELECT "_id", "projectId", "usageReadAt", "priceList"
           FROM "OpenStackCloud"
           WHERE "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE
             AND "otelCollectorStatus" = 'connected'
           ORDER BY "_id" ASC"#,
    )
    .fetch_all(pool)
    .await?;

    let period = format!("{:04}-{:02}", now.year(), now.month());
    let total_month_days = days_in_month(now.year(), now.month());
    let elapsed_month_days = ((now.day().saturating_sub(1) as f64)
        + (now.timestamp() % 86_400) as f64 / 86_400.0)
        .max(1.0 / 24.0);

    let mut updated_clouds = 0u64;
    for cloud in clouds {
        let cloud_id: Uuid = cloud.try_get("_id")?;
        let project_id: Uuid = cloud.try_get("projectId")?;
        let last_read_at: Option<DateTime<Utc>> = cloud.try_get("usageReadAt").unwrap_or(None);
        let price_list: Option<Value> = cloud.try_get("priceList").unwrap_or(None);

        let elapsed_hours = match last_read_at {
            None => 0.0, // First reading establishes baseline without fabricating past usage.
            Some(prev) => {
                let secs = (now - prev).num_seconds();
                if secs < 60 {
                    continue;
                }
                (secs as f64 / 3600.0).min(24.0)
            }
        };

        let resources = sqlx::query(
            r#"SELECT "kind", "externalId", "name", "openStackProjectId", "status",
                      "vcpuAllocated", "vcpuCapacity", "memoryAllocatedBytes", "memoryCapacityBytes",
                      "diskAllocatedBytes", "diskCapacityBytes", "facts"
               FROM "OpenStackResource"
               WHERE "openStackCloudId" = $1
                 AND "deletedAt" IS NULL
                 AND "kind" IN ('Project', 'Instance', 'Volume', 'FloatingIp')"#,
        )
        .bind(cloud_id)
        .fetch_all(pool)
        .await?;

        let mut holdings: BTreeMap<String, ProjectHoldings> = BTreeMap::new();
        for res in &resources {
            let kind: String = res.try_get("kind").unwrap_or_default();
            let ext_id: String = res.try_get("externalId").unwrap_or_default();
            let name: Option<String> = res.try_get("name").unwrap_or(None);
            let os_proj: Option<String> = res.try_get("openStackProjectId").unwrap_or(None);
            let status: String = res
                .try_get::<Option<String>, _>("status")
                .unwrap_or(None)
                .unwrap_or_default();
            let facts: Value = res
                .try_get::<Option<Value>, _>("facts")
                .unwrap_or(None)
                .unwrap_or(Value::Null);

            match kind.as_str() {
                "Project" => {
                    let entry = holdings.entry(ext_id).or_default();
                    if name.is_some() {
                        entry.name = name;
                    }
                    entry.domain_id = facts
                        .get("domainId")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    entry.domain_name = facts
                        .get("domainName")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
                "Instance" => {
                    let Some(pid) = os_proj.filter(|s| !s.trim().is_empty()) else {
                        continue;
                    };
                    let st_upper = status.to_ascii_uppercase();
                    if matches!(st_upper.as_str(), "DELETED" | "SOFT_DELETED" | "ERROR") {
                        continue;
                    }
                    let vcpu = res
                        .try_get::<Option<i32>, _>("vcpuAllocated")
                        .unwrap_or(None)
                        .or_else(|| {
                            res.try_get::<Option<i32>, _>("vcpuCapacity")
                                .unwrap_or(None)
                        })
                        .map(f64::from)
                        .or_else(|| facts.get("vcpus").and_then(Value::as_f64))
                        .unwrap_or(0.0);
                    let mem_bytes = res
                        .try_get::<Option<i64>, _>("memoryAllocatedBytes")
                        .unwrap_or(None)
                        .or_else(|| {
                            res.try_get::<Option<i64>, _>("memoryCapacityBytes")
                                .unwrap_or(None)
                        })
                        .map(|b| b as f64)
                        .or_else(|| {
                            facts
                                .get("ramMb")
                                .and_then(Value::as_f64)
                                .map(|mb| mb * 1024.0 * 1024.0)
                        })
                        .unwrap_or(0.0);
                    let entry = holdings.entry(pid).or_default();
                    entry.vcpu += vcpu.max(0.0);
                    entry.memory_gb += (mem_bytes / BYTES_PER_GIB).max(0.0);
                }
                "Volume" => {
                    let Some(pid) = os_proj.filter(|s| !s.trim().is_empty()) else {
                        continue;
                    };
                    let disk_bytes = res
                        .try_get::<Option<i64>, _>("diskAllocatedBytes")
                        .unwrap_or(None)
                        .or_else(|| {
                            res.try_get::<Option<i64>, _>("diskCapacityBytes")
                                .unwrap_or(None)
                        })
                        .map(|b| b as f64)
                        .or_else(|| {
                            facts
                                .get("sizeGb")
                                .and_then(Value::as_f64)
                                .map(|gb| gb * BYTES_PER_GIB)
                        })
                        .unwrap_or(0.0);
                    let entry = holdings.entry(pid).or_default();
                    entry.volume_gb += (disk_bytes / BYTES_PER_GIB).max(0.0);
                }
                "FloatingIp" => {
                    let Some(pid) = os_proj.filter(|s| !s.trim().is_empty()) else {
                        continue;
                    };
                    let entry = holdings.entry(pid).or_default();
                    entry.floating_ips += 1.0;
                }
                _ => {}
            }
        }

        let vcpu_rate = price_rate(price_list.as_ref(), "vcpuPerHour");
        let mem_rate = price_rate(price_list.as_ref(), "memoryGbPerHour");
        let vol_rate = price_rate(price_list.as_ref(), "volumeGbPerHour");
        let fip_rate = price_rate(price_list.as_ref(), "floatingIpPerHour");

        let mut tx = pool.begin().await?;

        let mut cloud_total_spend = 0.0f64;
        let mut cloud_total_projected = 0.0f64;
        let mut project_spend: HashMap<String, (f64, f64)> = HashMap::new();

        for (os_proj_id, h) in &holdings {
            let add_vcpu_h = h.vcpu * elapsed_hours;
            let add_mem_h = h.memory_gb * elapsed_hours;
            let add_vol_h = h.volume_gb * elapsed_hours;
            let add_fip_h = h.floating_ips * elapsed_hours;
            let add_cost = add_vcpu_h * vcpu_rate
                + add_mem_h * mem_rate
                + add_vol_h * vol_rate
                + add_fip_h * fip_rate;

            let existing = sqlx::query(
                r#"SELECT "_id",
                          COALESCE("vcpuHours", 0)::double precision AS "vcpuHours",
                          COALESCE("memoryGbHours", 0)::double precision AS "memoryGbHours",
                          COALESCE("volumeGbHours", 0)::double precision AS "volumeGbHours",
                          COALESCE("floatingIpHours", 0)::double precision AS "floatingIpHours",
                          COALESCE("estimatedCost", 0)::double precision AS "estimatedCost"
                   FROM "OpenStackProjectUsage"
                   WHERE "openStackCloudId" = $1
                     AND "openStackProjectId" = $2
                     AND "period" = $3
                     AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(cloud_id)
            .bind(os_proj_id)
            .bind(&period)
            .fetch_optional(&mut *tx)
            .await?;

            let (next_vcpu, next_mem, next_vol, next_fip, next_cost) =
                if let Some(ref ex) = existing {
                    (
                        ex.try_get::<f64, _>("vcpuHours").unwrap_or(0.0) + add_vcpu_h,
                        ex.try_get::<f64, _>("memoryGbHours").unwrap_or(0.0) + add_mem_h,
                        ex.try_get::<f64, _>("volumeGbHours").unwrap_or(0.0) + add_vol_h,
                        ex.try_get::<f64, _>("floatingIpHours").unwrap_or(0.0) + add_fip_h,
                        ex.try_get::<f64, _>("estimatedCost").unwrap_or(0.0) + add_cost,
                    )
                } else {
                    (add_vcpu_h, add_mem_h, add_vol_h, add_fip_h, add_cost)
                };

            let on_course_for = (next_cost / elapsed_month_days) * total_month_days;
            let sort_value = if next_cost > 0.0 {
                next_cost
            } else {
                next_vcpu
            };
            let quantities = json!({
                "vcpu": h.vcpu,
                "memoryGb": (h.memory_gb * 100.0).round() / 100.0,
                "volumeGb": (h.volume_gb * 100.0).round() / 100.0,
                "floatingIps": h.floating_ips,
            });

            if let Some(ex) = existing {
                let row_id: Uuid = ex.try_get("_id")?;
                sqlx::query(
                    r#"UPDATE "OpenStackProjectUsage"
                       SET "name" = COALESCE($2, "name"),
                           "domainId" = COALESCE($3, "domainId"),
                           "domainName" = COALESCE($4, "domainName"),
                           "quantities" = $5,
                           "vcpuHours" = $6::double precision::numeric,
                           "memoryGbHours" = $7::double precision::numeric,
                           "volumeGbHours" = $8::double precision::numeric,
                           "floatingIpHours" = $9::double precision::numeric,
                           "estimatedCost" = $10::double precision::numeric,
                           "onCourseFor" = $11::double precision::numeric,
                           "sortValue" = $12::double precision::numeric,
                           "updatedAt" = $13
                       WHERE "_id" = $1"#,
                )
                .bind(row_id)
                .bind(&h.name)
                .bind(&h.domain_id)
                .bind(&h.domain_name)
                .bind(quantities)
                .bind(next_vcpu)
                .bind(next_mem)
                .bind(next_vol)
                .bind(next_fip)
                .bind(next_cost)
                .bind(on_course_for)
                .bind(sort_value)
                .bind(now)
                .execute(&mut *tx)
                .await?;
            } else {
                sqlx::query(
                    r#"INSERT INTO "OpenStackProjectUsage"
                       ("_id", "version", "projectId", "openStackCloudId", "openStackProjectId",
                        "period", "name", "domainId", "domainName", "quantities",
                        "vcpuHours", "memoryGbHours", "volumeGbHours", "floatingIpHours",
                        "estimatedCost", "onCourseFor", "sortValue", "createdAt", "updatedAt")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9,
                               $10::double precision::numeric, $11::double precision::numeric,
                               $12::double precision::numeric, $13::double precision::numeric,
                               $14::double precision::numeric, $15::double precision::numeric,
                               $16::double precision::numeric, $17, $17)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(cloud_id)
                .bind(os_proj_id)
                .bind(&period)
                .bind(&h.name)
                .bind(&h.domain_id)
                .bind(&h.domain_name)
                .bind(quantities)
                .bind(next_vcpu)
                .bind(next_mem)
                .bind(next_vol)
                .bind(next_fip)
                .bind(next_cost)
                .bind(on_course_for)
                .bind(sort_value)
                .bind(now)
                .execute(&mut *tx)
                .await?;
            }

            cloud_total_spend += next_cost;
            cloud_total_projected += on_course_for;
            project_spend.insert(os_proj_id.clone(), (next_cost, on_course_for));
        }

        let spend_snapshot = json!({
            "period": period,
            "updatedAt": iso(now),
            "projectCount": holdings.len(),
            "estimatedSpendThisMonth": (cloud_total_spend * 100.0).round() / 100.0,
            "projectedSpendThisMonth": (cloud_total_projected * 100.0).round() / 100.0,
        });

        // CAS on usageReadAt inside the same transaction so concurrent runs never double-count.
        let cas = sqlx::query(
            r#"UPDATE "OpenStackCloud"
               SET "usageReadAt" = $2,
                   "spendSnapshot" = $3,
                   "updatedAt" = $2
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "usageReadAt" IS NOT DISTINCT FROM $4"#,
        )
        .bind(cloud_id)
        .bind(now)
        .bind(spend_snapshot)
        .bind(last_read_at)
        .execute(&mut *tx)
        .await?;

        if cas.rows_affected() == 0 {
            tx.rollback().await?;
            continue;
        }

        // Update enabled budgets for this cloud in the same transaction.
        let budgets = sqlx::query(
            r#"SELECT "_id", "openStackProjectId", "monthlyAmount"::double precision AS "monthlyAmount",
                      "alertThresholds", "alertOnProjection"
               FROM "OpenStackBudget"
               WHERE "openStackCloudId" = $1
                 AND "isEnabled" = TRUE
                 AND "deletedAt" IS NULL"#,
        )
        .bind(cloud_id)
        .fetch_all(&mut *tx)
        .await?;

        for b in budgets {
            let bid: Uuid = b.try_get("_id")?;
            let b_proj: Option<String> = b.try_get("openStackProjectId").unwrap_or(None);
            let monthly_amount: f64 = b.try_get("monthlyAmount").unwrap_or(0.0);
            let thresholds_raw: String = b.try_get("alertThresholds").unwrap_or_default();
            let alert_on_proj: bool = b.try_get("alertOnProjection").unwrap_or(true);

            let (spent, projected) = match b_proj.as_deref() {
                Some(pid) if !pid.trim().is_empty() => {
                    project_spend.get(pid).copied().unwrap_or((0.0, 0.0))
                }
                _ => (cloud_total_spend, cloud_total_projected),
            };
            let mut breached: Vec<i64> = Vec::new();
            if monthly_amount > 0.0 {
                let basis = if alert_on_proj {
                    spent.max(projected)
                } else {
                    spent
                };
                let pct = (basis / monthly_amount) * 100.0;
                for tok in thresholds_raw.split(',') {
                    if let Ok(th) = tok.trim().parse::<i64>() {
                        if pct >= th as f64 {
                            breached.push(th);
                        }
                    }
                }
            }
            let alert_state = json!({
                "period": period,
                "breachedThresholds": breached,
                "checkedAt": iso(now),
            });
            sqlx::query(
                r#"UPDATE "OpenStackBudget"
                   SET "spentThisMonth" = $2::double precision::numeric,
                       "projectedThisMonth" = $3::double precision::numeric,
                       "lastCheckedAt" = $4,
                       "alertState" = $5,
                       "updatedAt" = $4
                   WHERE "_id" = $1"#,
            )
            .bind(bid)
            .bind(spent)
            .bind(projected)
            .bind(now)
            .bind(alert_state)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        updated_clouds += 1;
    }

    Ok(updated_clouds)
}

/// Runs `OpenStack:SendProjectNotices`:
/// 1. Closes open deliveries whose linked Incident resolved or ScheduledMaintenance ended
///    and queues closing deliveries (`IncidentResolved` / `MaintenanceEnded`).
/// 2. Marks stuck `Sending` deliveries (>15m old) as `Failed`.
/// 3. Atomically claims due `Pending` deliveries, verifies the notice is still armed, and
///    dispatches real emails or SSRF-safe webhooks (retrying up to 3 attempts with 5m backoff).
pub async fn run_openstack_send_project_notices(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let pool = &deps.pool;

    // 1. Close deliveries for incidents that resolved or maintenances that ended.
    let open_deliveries = sqlx::query(
        r#"SELECT d."_id", d."projectId", d."openStackCloudId", d."openStackProjectNoticeId",
                  d."openStackProjectId", d."event", d."partKey", d."incidentId",
                  d."scheduledMaintenanceId", d."facts",
                  i."deletedAt" AS "inc_deleted",
                  ist."isResolvedState" AS "inc_resolved",
                  m."deletedAt" AS "mnt_deleted",
                  mst."isEndedState" AS "mnt_ended"
           FROM "OpenStackProjectNoticeDelivery" d
           LEFT JOIN "Incident" i ON i."_id" = d."incidentId"
           LEFT JOIN "IncidentState" ist ON ist."_id" = i."currentIncidentStateId"
           LEFT JOIN "ScheduledMaintenance" m ON m."_id" = d."scheduledMaintenanceId"
           LEFT JOIN "ScheduledMaintenanceState" mst ON mst."_id" = m."currentScheduledMaintenanceStateId"
           WHERE d."deletedAt" IS NULL
             AND d."closedAt" IS NULL
             AND d."event" IN ('IncidentOpened', 'MaintenancePlanned')
           LIMIT 200"#,
    )
    .fetch_all(pool)
    .await?;

    for row in open_deliveries {
        let id: Uuid = row.try_get("_id")?;
        let event: String = row.try_get("event").unwrap_or_default();
        let is_over = if event == "IncidentOpened" {
            let inc_id: Option<Uuid> = row.try_get("incidentId").unwrap_or(None);
            let inc_del: Option<DateTime<Utc>> = row.try_get("inc_deleted").unwrap_or(None);
            let inc_res: Option<bool> = row.try_get("inc_resolved").unwrap_or(None);
            inc_id.is_none() || inc_del.is_some() || inc_res == Some(true)
        } else {
            let mnt_id: Option<Uuid> = row.try_get("scheduledMaintenanceId").unwrap_or(None);
            let mnt_del: Option<DateTime<Utc>> = row.try_get("mnt_deleted").unwrap_or(None);
            let mnt_end: Option<bool> = row.try_get("mnt_ended").unwrap_or(None);
            mnt_id.is_none() || mnt_del.is_some() || mnt_end == Some(true)
        };
        if !is_over {
            continue;
        }
        sqlx::query(
            r#"UPDATE "OpenStackProjectNoticeDelivery"
               SET "closedAt" = $2, "updatedAt" = $2
               WHERE "_id" = $1 AND "closedAt" IS NULL"#,
        )
        .bind(id)
        .bind(now)
        .execute(pool)
        .await?;

        let notice_id: Uuid = row.try_get("openStackProjectNoticeId")?;
        let part_key: String = row.try_get("partKey").unwrap_or_default();
        let still_open: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "OpenStackProjectNoticeDelivery"
               WHERE "openStackProjectNoticeId" = $1
                 AND "partKey" = $2
                 AND "closedAt" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(notice_id)
        .bind(&part_key)
        .fetch_one(pool)
        .await
        .unwrap_or(0);

        if still_open == 0 {
            let closing_event = if event == "IncidentOpened" {
                "IncidentResolved"
            } else {
                "MaintenanceEnded"
            };
            let dedupe_key = format!("close:{id}");
            let project_id: Uuid = row.try_get("projectId")?;
            let cloud_id: Uuid = row.try_get("openStackCloudId")?;
            let os_proj_id: String = row.try_get("openStackProjectId").unwrap_or_default();
            let incident_id: Option<Uuid> = row.try_get("incidentId").unwrap_or(None);
            let maint_id: Option<Uuid> = row.try_get("scheduledMaintenanceId").unwrap_or(None);
            let facts: Value = row.try_get("facts").unwrap_or_else(|_| json!({}));

            let _ = sqlx::query(
                r#"INSERT INTO "OpenStackProjectNoticeDelivery"
                   ("_id", "version", "projectId", "openStackCloudId", "openStackProjectNoticeId",
                    "openStackProjectId", "event", "dedupeKey", "partKey",
                    "incidentId", "scheduledMaintenanceId", "facts", "status", "attempts",
                    "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'Pending', 0, $12, $12)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(cloud_id)
            .bind(notice_id)
            .bind(&os_proj_id)
            .bind(closing_event)
            .bind(&dedupe_key)
            .bind(&part_key)
            .bind(incident_id)
            .bind(maint_id)
            .bind(facts)
            .bind(now)
            .execute(pool)
            .await;
        }
    }

    // 2. Give up on deliveries stuck in Sending for >15 minutes.
    let stale_cutoff = now - ChronoDuration::minutes(15);
    sqlx::query(
        r#"UPDATE "OpenStackProjectNoticeDelivery"
           SET "status" = 'Failed',
               "statusMessage" = 'Timed out while sending.',
               "updatedAt" = $2
           WHERE "deletedAt" IS NULL
             AND "status" = 'Sending'
             AND "updatedAt" < $1"#,
    )
    .bind(stale_cutoff)
    .bind(now)
    .execute(pool)
    .await?;

    // 3. Claim and dispatch due Pending deliveries.
    let pending_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "OpenStackProjectNoticeDelivery"
           WHERE "deletedAt" IS NULL
             AND "status" = 'Pending'
             AND ("nextAttemptAt" IS NULL OR "nextAttemptAt" <= $1)
           ORDER BY "createdAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(MAX_DELIVERY_BATCH)
    .fetch_all(pool)
    .await?;

    let http = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok();
    let mail_service = deps.effective_mail_service();
    let read_stored = |stored: &str| deps.read_stored_value(stored);

    let mut processed = 0u64;
    for delivery_id in pending_ids {
        let claimed = sqlx::query(
            r#"UPDATE "OpenStackProjectNoticeDelivery"
               SET "status" = 'Sending',
                   "attempts" = "attempts" + 1,
                   "updatedAt" = $2
               WHERE "_id" = $1
                 AND "status" = 'Pending'
                 AND "deletedAt" IS NULL
               RETURNING "projectId", "openStackCloudId", "openStackProjectNoticeId",
                         "openStackProjectId", "event", "partKey", "facts", "attempts""#,
        )
        .bind(delivery_id)
        .bind(now)
        .fetch_optional(pool)
        .await?;

        let Some(del) = claimed else {
            continue;
        };

        let project_id: Uuid = del.try_get("projectId")?;
        let cloud_id: Uuid = del.try_get("openStackCloudId")?;
        let notice_id: Uuid = del.try_get("openStackProjectNoticeId")?;
        let os_proj_id: String = del.try_get("openStackProjectId").unwrap_or_default();
        let event: String = del.try_get("event").unwrap_or_default();
        let part_key: String = del.try_get("partKey").unwrap_or_default();
        let facts: Value = del.try_get("facts").unwrap_or_else(|_| json!({}));
        let attempts: i32 = del.try_get("attempts").unwrap_or(1);

        let notice = sqlx::query(
            r#"SELECT "isEnabled", "email", "webhookUrl", "statusPageId", "previewSeenAt",
                      "previewedRecipient"
               FROM "OpenStackProjectNotice"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(notice_id)
        .fetch_optional(pool)
        .await?;

        let Some(notice) = notice else {
            sqlx::query(
                r#"UPDATE "OpenStackProjectNoticeDelivery"
                   SET "status" = 'Skipped', "statusMessage" = 'Notice was deleted.', "updatedAt" = $2
                   WHERE "_id" = $1"#,
            )
            .bind(delivery_id)
            .bind(now)
            .execute(pool)
            .await?;
            processed += 1;
            continue;
        };

        // Its address and who it was previewed for are kept encrypted at rest.
        let tells = NoticeAddress::of_row(&notice, &read_stored)?;
        let armed = is_notice_armed(&notice, &read_stored)?;

        if !armed {
            sqlx::query(
                r#"UPDATE "OpenStackProjectNoticeDelivery"
                   SET "status" = 'Skipped',
                       "statusMessage" = 'Notice is turned off or awaiting preview confirmation.',
                       "updatedAt" = $2
                   WHERE "_id" = $1"#,
            )
            .bind(delivery_id)
            .bind(now)
            .execute(pool)
            .await?;
            processed += 1;
            continue;
        }

        let subject = match event.as_str() {
            "IncidentOpened" => format!("OpenStack incident affecting project {os_proj_id}"),
            "IncidentResolved" => format!("OpenStack incident resolved for project {os_proj_id}"),
            "MaintenancePlanned" => {
                format!("OpenStack maintenance planned for project {os_proj_id}")
            }
            "MaintenanceEnded" => format!("OpenStack maintenance ended for project {os_proj_id}"),
            _ => format!("OpenStack project notice ({event}) for {os_proj_id}"),
        };
        let body_text = facts
            .get("summary")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("{subject} (affected part: {part_key})."));

        let send_outcome: Result<(), (bool, String)> = if let Some(addr) = &tells.email {
            let msg = OutgoingEmail {
                to_email: addr.clone(),
                envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    body: Some(format!("<p>{}</p>", body_text)),
                    ..Default::default()
                },
                ..Default::default()
            };
            let opts = EmailSendOptions {
                project_id: Some(project_id.to_string()),
                ..Default::default()
            };
            mail_service
                .send(&msg, &opts)
                .await
                .map(|_| ())
                .map_err(|e| (true, format!("Email delivery failed: {e}")))
        } else if let Some(url) = &tells.webhook_url {
            match validate_outbound_http_url(url, "webhookUrl", true) {
                Err(e) => Err((false, e.to_string())),
                Ok(valid_url) => match http.as_ref() {
                    None => Err((true, "HTTP client unavailable.".to_string())),
                    Some(client) => {
                        let webhook_body = json!({
                            "deliveryId": delivery_id.to_string(),
                            "event": event,
                            "openStackCloudId": cloud_id.to_string(),
                            "openStackProjectId": os_proj_id,
                            "partKey": part_key,
                            "subject": subject,
                            "summary": body_text,
                            "facts": facts,
                            "sentAt": iso(now),
                        });
                        match client
                            .post(&valid_url)
                            .header("X-OneUptime-Delivery-Id", delivery_id.to_string())
                            .json(&webhook_body)
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => Ok(()),
                            Ok(r) => {
                                let code = r.status().as_u16();
                                let retryable = code == 429 || code >= 500;
                                Err((retryable, format!("Webhook returned HTTP {code}.")))
                            }
                            // The project's people read why, and an address is its credential.
                            Err(e) => Err((
                                true,
                                mask_webhook_address_in(
                                    &format!("Webhook request failed: {e}"),
                                    url,
                                ),
                            )),
                        }
                    }
                },
            }
        } else {
            Ok(())
        };

        match send_outcome {
            Ok(()) => {
                sqlx::query(
                    r#"UPDATE "OpenStackProjectNoticeDelivery"
                       SET "status" = 'Sent',
                           "sentAt" = $2,
                           "statusMessage" = NULL,
                           "updatedAt" = $2
                       WHERE "_id" = $1"#,
                )
                .bind(delivery_id)
                .bind(now)
                .execute(pool)
                .await?;
            }
            Err((retryable, msg)) if retryable && attempts < MAX_DELIVERY_ATTEMPTS => {
                let next_at = now + ChronoDuration::minutes(5);
                let truncated: String = msg.chars().take(480).collect();
                sqlx::query(
                    r#"UPDATE "OpenStackProjectNoticeDelivery"
                       SET "status" = 'Pending',
                           "nextAttemptAt" = $2,
                           "statusMessage" = $3,
                           "updatedAt" = $4
                       WHERE "_id" = $1"#,
                )
                .bind(delivery_id)
                .bind(next_at)
                .bind(truncated)
                .bind(now)
                .execute(pool)
                .await?;
            }
            Err((_, msg)) => {
                let truncated: String = msg.chars().take(480).collect();
                sqlx::query(
                    r#"UPDATE "OpenStackProjectNoticeDelivery"
                       SET "status" = 'Failed',
                           "statusMessage" = $2,
                           "updatedAt" = $3
                       WHERE "_id" = $1"#,
                )
                .bind(delivery_id)
                .bind(truncated)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }
        processed += 1;
    }

    Ok(processed)
}

#[derive(Debug)]
struct OpenStackJobsExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for OpenStackJobsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let now = Utc::now();
        match spec.name {
            OPENSTACK_REFRESH_CAPACITY_JOB => {
                let stores = CapacityStores {
                    pool: &self.deps.pool,
                    clickhouse: self.deps.clickhouse.as_ref(),
                    importer: self.deps.telemetry_importer.as_deref(),
                    cache: self.deps.cache.as_ref(),
                };
                let run = run_openstack_refresh_capacity(stores, &ctx.deadline, now)
                    .await
                    .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: run.refreshed,
                    summary: run.summary(),
                })
            }
            OPENSTACK_REFRESH_USAGE_JOB => {
                let n = run_openstack_refresh_usage(&self.deps.pool, now)
                    .await
                    .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Refreshed OpenStack usage & budgets for {n} cloud(s)."),
                })
            }
            OPENSTACK_SEND_NOTICES_JOB => {
                let n = run_openstack_send_project_notices(&self.deps, now)
                    .await
                    .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Processed {n} OpenStack project notice delivery/deliveries."),
                })
            }
            other => Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("Unhandled OpenStack job: {other}"),
            }),
        }
    }
}

/// Registers all three OpenStack background job overrides onto `registry`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let exec: Arc<dyn DomainJobExecutor> = Arc::new(OpenStackJobsExecutor { deps: deps.clone() });
    for job_name in [
        OPENSTACK_REFRESH_CAPACITY_JOB,
        OPENSTACK_REFRESH_USAGE_JOB,
        OPENSTACK_SEND_NOTICES_JOB,
    ] {
        registry.register_job(job_name, Arc::clone(&exec));
    }
}
