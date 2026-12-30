//! The rows of an OpenStack cloud's inventory (`OpenStackResourceService` and
//! `OpenStackCloudService.updateLastSeen`).
//!
//! A row is written by its key, and what a batch does not say of it is kept. It is written
//! only when something changed or when it was last seen long enough ago: a cloud of a
//! hundred thousand parts is read every two minutes, and most of it is as it was.

use super::finish::{inventory_fact_key, RouterWithoutAgents};
use super::{is_empty_when_stopped, kind, regional, OptionalServiceScrape, Part, CORE_SERVICES};
use crate::inventory::container_host::{parse_id, InventoryWriteError};
use crate::inventory::heartbeat::{self, Extras, MetadataValue, OPENSTACK_CLOUD};
use crate::inventory::js::js_number_value;
use crate::inventory::snapshot::{int4, int8};
use crate::inventory::{long_text, short_text, UPSERT_BATCH_SIZE};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Postgres, QueryBuilder, Row};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

/// `OPENSTACK_INVENTORY_STALE_MINUTES`: after how many minutes unseen the clean-up takes a
/// part away.
pub const OPENSTACK_INVENTORY_STALE_MINUTES_ENV: &str = "OPENSTACK_INVENTORY_STALE_MINUTES";

const DEFAULT_STALE_MINUTES: u64 = 15;
const MINIMUM_STALE_MINUTES: u64 = 5;

/// `MAX_ROW_TOUCH_INTERVAL_IN_SECONDS`.
const MAX_ROW_TOUCH_INTERVAL_IN_SECONDS: u64 = 5 * 60;

static ROW_TOUCH_INTERVAL_IN_SECONDS: AtomicU64 = AtomicU64::new(MAX_ROW_TOUCH_INTERVAL_IN_SECONDS);

/// `OPENSTACK_EMPTY_ANSWER_SINCE_FACT`: since when a service answers with nothing at all.
pub const EMPTY_ANSWER_SINCE_FACT: &str = "emptyAnswerSince";

/// When a service that every cloud runs had last answered in the region, as of the latest answer
/// with nothing in it. While Keystone can't be logged in to, every answer is empty and this
/// stands still: only what was empty while others answered has left the cloud.
pub const CORE_ANSWERED_AT_FACT: &str = "coreAnsweredAt";

/// The columns a batch leaves as they are when it does not say them.
const KEPT_COLUMNS: [&str; 14] = [
    "name",
    "regionName",
    "availabilityZone",
    "hypervisorName",
    "openStackProjectId",
    "status",
    "adminState",
    "vcpuCapacity",
    "vcpuAllocated",
    "memoryCapacityBytes",
    "memoryAllocatedBytes",
    "diskCapacityBytes",
    "diskAllocatedBytes",
    "instanceCount",
];

/// `getRowTouchIntervalInSeconds`: how long a row that has not changed is left unwritten: a
/// third of the stale window, and five minutes at most.
fn row_touch_interval(setting: Option<&str>) -> u64 {
    let stale_minutes = setting.and_then(crate::inventory::js::js_parse_int).map_or(
        DEFAULT_STALE_MINUTES,
        |minutes| {
            // Whole and above zero, as it is at least the minimum.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let minutes = minutes.max(MINIMUM_STALE_MINUTES as f64) as u64;
            minutes
        },
    );
    MAX_ROW_TOUCH_INTERVAL_IN_SECONDS.min(stale_minutes.saturating_mul(60) / 3)
}

/// Sets how long this process leaves an unchanged row unwritten, from what
/// `OPENSTACK_INVENTORY_STALE_MINUTES` says.
pub fn configure(stale_minutes: Option<&str>) {
    ROW_TOUCH_INTERVAL_IN_SECONDS.store(row_touch_interval(stale_minutes), Ordering::Relaxed);
}

/// What a cloud's inventory counts (`OpenStackInventorySummary`), as far as its own row
/// holds it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CloudCounts {
    /// How many instances it holds.
    pub instance_count: i64,
    /// Each column of the cloud's row, in Node's order.
    columns: Vec<(&'static str, f64)>,
}

/// One region's instances of one status or of one project.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceCount {
    /// The region.
    pub region_name: Option<String>,
    /// The status, or the project's id.
    pub of: Option<String>,
    /// How many.
    pub count: i64,
}

/// A cloud's row, and whose it is.
#[derive(Debug, Clone)]
pub struct Cloud {
    project: Uuid,
    cloud: Uuid,
    /// The row's id, as text.
    pub id: String,
}

/// A part as its row holds it: its texts cut to their columns.
struct PartRow<'a> {
    part: &'a Part,
    external_id: String,
}

impl Cloud {
    /// The cloud `cloud_id` of `project_id`.
    ///
    /// # Errors
    /// When one of them is no id.
    pub fn new(project_id: &str, cloud_id: &str) -> Result<Self, InventoryWriteError> {
        Ok(Self {
            project: parse_id(project_id)?,
            cloud: parse_id(cloud_id)?,
            id: cloud_id.to_string(),
        })
    }

    /// `bulkUpsert`.
    pub(super) async fn upsert_parts(
        &self,
        pool: &PgPool,
        parts: &[Part],
    ) -> Result<(), InventoryWriteError> {
        // In the order of their keys, so two batches never hold each other's rows; and one
        // row per key, as a statement may not write one twice.
        let mut rows: BTreeMap<(&str, String), PartRow<'_>> = BTreeMap::new();
        for part in parts {
            let external_id = short_text(&part.external_id);
            let row = PartRow {
                part,
                external_id: external_id.clone(),
            };
            let key = (part.kind, external_id);
            match rows.get(&key) {
                Some(kept) if kept.part.observed_at > part.observed_at => {}
                _ => {
                    rows.insert(key, row);
                }
            }
        }
        let rows: Vec<PartRow<'_>> = rows.into_values().collect();
        let touch_interval = ROW_TOUCH_INTERVAL_IN_SECONDS.load(Ordering::Relaxed);
        for chunk in rows.chunks(UPSERT_BATCH_SIZE) {
            upsert_statement(self, chunk, touch_interval)
                .build()
                .execute(pool)
                .await?;
        }
        Ok(())
    }

    /// `reconcileHypervisorStates`: a hypervisor is in the state its `nova-compute` is in.
    pub(super) async fn reconcile_hypervisor_states(
        &self,
        pool: &PgPool,
        short_host_names: &[String],
    ) -> Result<(), InventoryWriteError> {
        if short_host_names.is_empty() {
            return Ok(());
        }
        // `getOpenStackShortHostName` in SQL.
        let short_name = |column: &str| {
            format!(
                "(CASE WHEN {column} ~ '^[0-9.]+$' OR {column} LIKE '%:%' THEN {column} ELSE split_part({column}, '.', 1) END)"
            )
        };
        let host_name = short_name(r#"host."hypervisorName""#);
        let service_host = short_name(r#"service."facts"->>'host'"#);
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "OpenStackResource" AS host
               SET "status" = service."status",
                   "adminState" = service."adminState",
                   "disabledReason" = service."disabledReason",
                   "availabilityZone" = COALESCE(host."availabilityZone", service."availabilityZone"),
                   "stateChangedAt" = CASE
                     WHEN host."status" IS DISTINCT FROM service."status"
                       OR host."adminState" IS DISTINCT FROM service."adminState"
                     THEN COALESCE(service."stateChangedAt", service."lastSeenAt")
                     ELSE host."stateChangedAt"
                   END,
                   "updatedAt" = now()
               FROM "OpenStackResource" AS service
               WHERE host."projectId" = $1 AND host."openStackCloudId" = $2
                 AND host."kind" = '{hypervisor}'
                 AND service."projectId" = $1 AND service."openStackCloudId" = $2
                 AND service."kind" = '{service}'
                 AND service."name" = 'nova-compute'
                 AND service."regionName" IS NOT DISTINCT FROM host."regionName"
                 AND {service_host} = {host_name}
                 AND {host_name} = ANY($3::text[])
                 AND (host."status" IS DISTINCT FROM service."status"
                   OR host."adminState" IS DISTINCT FROM service."adminState"
                   OR host."disabledReason" IS DISTINCT FROM service."disabledReason"
                   OR (host."availabilityZone" IS NULL AND service."availabilityZone" IS NOT NULL))"#,
            hypervisor = kind::HYPERVISOR,
            service = kind::SERVICE,
        )))
        .bind(self.project)
        .bind(self.cloud)
        .bind(short_host_names)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// `reconcileHypervisorCapacity`: what a hypervisor can give, worked out from what
    /// Placement said of it over several batches.
    pub(super) async fn reconcile_hypervisor_capacity(
        &self,
        pool: &PgPool,
        hypervisor_names: &[String],
    ) -> Result<(), InventoryWriteError> {
        if hypervisor_names.is_empty() {
            return Ok(());
        }
        let capacity = |resource_class: &str, scale: u64| {
            let number = |field: &str| {
                format!(
                    r#"("facts"->>'{}')::numeric"#,
                    inventory_fact_key(resource_class, field)
                )
            };
            let unreserved = format!("({} - {})", number("total"), number("reserved"));
            format!(
                "TRUNC((CASE WHEN {unreserved} < 0 THEN 0 ELSE {unreserved} END) * {ratio} * {scale})",
                ratio = number("ratio"),
            )
        };
        let vcpu = capacity("VCPU", 1);
        let memory = capacity("MEMORY_MB", 1024 * 1024);
        let disk = capacity("DISK_GB", 1024 * 1024 * 1024);
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "OpenStackResource"
               SET "vcpuCapacity" = COALESCE({vcpu}, "vcpuCapacity"),
                   "memoryCapacityBytes" = COALESCE({memory}, "memoryCapacityBytes"),
                   "diskCapacityBytes" = COALESCE({disk}, "diskCapacityBytes"),
                   "updatedAt" = now()
               WHERE "projectId" = $1 AND "openStackCloudId" = $2
                 AND "kind" = '{hypervisor}'
                 AND "hypervisorName" = ANY($3::text[])
                 AND "deletedAt" IS NULL
                 AND ("vcpuCapacity" IS DISTINCT FROM COALESCE({vcpu}, "vcpuCapacity")
                   OR "memoryCapacityBytes" IS DISTINCT FROM COALESCE({memory}, "memoryCapacityBytes")
                   OR "diskCapacityBytes" IS DISTINCT FROM COALESCE({disk}, "diskCapacityBytes"))"#,
            hypervisor = kind::HYPERVISOR,
        )))
        .bind(self.project)
        .bind(self.cloud)
        .bind(
            hypervisor_names
                .iter()
                .map(|name| short_text(name))
                .collect::<Vec<_>>(),
        )
        .execute(pool)
        .await?;
        Ok(())
    }

    /// `forgetAgentsOfRouters`: a router that is read without an agent lets go of the agents
    /// its row last heard of ten minutes before.
    pub(super) async fn forget_agents_of_routers(
        &self,
        pool: &PgPool,
        routers: &[RouterWithoutAgents],
    ) -> Result<(), InventoryWriteError> {
        if routers.is_empty() {
            return Ok(());
        }
        let (ids, before): (Vec<String>, Vec<DateTime<Utc>>) = routers
            .iter()
            .map(|router| {
                (
                    short_text(&router.external_id),
                    router.agents_reported_before,
                )
            })
            .unzip();
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "OpenStackResource" AS router
               SET "facts" = router."facts" - 'l3Agents' - 'l3AgentsReportedAt',
                   "updatedAt" = now()
               FROM unnest($3::text[], $4::timestamptz[]) AS heard("externalId", "agentsReportedBefore")
               WHERE router."projectId" = $1 AND router."openStackCloudId" = $2
                 AND router."kind" = '{router}'
                 AND router."externalId" = heard."externalId"
                 AND router."facts" ? 'l3Agents'
                 AND COALESCE(
                   (router."facts"->>'l3AgentsReportedAt')::timestamptz,
                   '-infinity'::timestamptz
                 ) < heard."agentsReportedBefore""#,
            router = kind::ROUTER,
        )))
        .bind(self.project)
        .bind(self.cloud)
        .bind(ids)
        .bind(before)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// `reconcileContainerClusterProjects`: a Magnum cluster that does not say its project
    /// belongs to its Heat stack's.
    pub(super) async fn reconcile_container_cluster_projects(
        &self,
        pool: &PgPool,
    ) -> Result<(), InventoryWriteError> {
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "OpenStackResource" AS cluster
               SET "openStackProjectId" = stack."openStackProjectId",
                   "updatedAt" = now()
               FROM "OpenStackResource" AS stack
               WHERE cluster."projectId" = $1 AND cluster."openStackCloudId" = $2
                 AND cluster."kind" = '{cluster}'
                 AND cluster."openStackProjectId" IS NULL
                 AND cluster."deletedAt" IS NULL
                 AND stack."projectId" = $1 AND stack."openStackCloudId" = $2
                 AND stack."kind" = '{stack}'
                 AND stack."externalId" = cluster."facts"->>'stackId'
                 AND stack."openStackProjectId" IS NOT NULL
                 AND stack."deletedAt" IS NULL"#,
            cluster = kind::CONTAINER_CLUSTER,
            stack = kind::STACK,
        )))
        .bind(self.project)
        .bind(self.cloud)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// `recordOptionalServiceScrapes`: what a scrape says is written on the row of a service
    /// that answered once; a service no cloud row knows is one the cloud does not run.
    pub(super) async fn record_scrapes(
        &self,
        pool: &PgPool,
        scrapes: &[OptionalServiceScrape],
    ) -> Result<(), InventoryWriteError> {
        for scrape in scrapes {
            let is_failed = scrape.answered == Some(false);
            let has_samples = scrape.samples.is_some_and(|samples| samples > 0.0);
            let is_empty = scrape.answered == Some(true)
                && scrape.samples == Some(0.0)
                && !is_empty_when_stopped(&scrape.service);
            let mut facts = Map::new();
            if let Some(seconds) = scrape.seconds {
                facts.insert("collectionSeconds".to_string(), js_number_value(seconds));
            }
            if scrape.answered.is_some() {
                facts.insert("scrapeFailed".to_string(), Value::Bool(is_failed));
            }
            let empty_since = if is_empty {
                format!(
                    r#"|| jsonb_build_object(
                         '{EMPTY_ANSWER_SINCE_FACT}', COALESCE("facts"->>'{EMPTY_ANSWER_SINCE_FACT}', $4::text),
                         '{CORE_ANSWERED_AT_FACT}', (
                           SELECT MAX(answer."at" COLLATE "C")
                           FROM "OpenStackResource" AS core
                           CROSS JOIN LATERAL (VALUES
                             (core."facts"->>'vouchedAt'), (core."facts"->>'previousVouchedAt')
                           ) AS answer ("at")
                           WHERE core."projectId" = $1 AND core."openStackCloudId" = $2
                             AND core."kind" = '{api}'
                             AND core."name" IN ('{core}')
                             AND core."regionName" IS NOT DISTINCT FROM "OpenStackResource"."regionName"
                             AND answer."at" COLLATE "C" <= $4::text))"#,
                    api = kind::API,
                    core = CORE_SERVICES.join("', '"),
                )
            } else if has_samples {
                format!(
                    "|| jsonb_build_object('{EMPTY_ANSWER_SINCE_FACT}', NULL::text, '{CORE_ANSWERED_AT_FACT}', NULL::text)"
                )
            } else {
                String::new()
            };
            sqlx::query(AssertSqlSafe(format!(
                r#"UPDATE "OpenStackResource"
                   SET "facts" = COALESCE("facts", '{{}}'::jsonb) || $3::jsonb {empty_since},
                       "status" = CASE WHEN $5::boolean THEN 'down' ELSE "status" END,
                       "stateChangedAt" = CASE
                         WHEN $5::boolean AND "status" IS DISTINCT FROM 'down'
                         THEN $4::text::timestamptz ELSE "stateChangedAt" END,
                       "updatedAt" = now()
                   WHERE "projectId" = $1 AND "openStackCloudId" = $2
                     AND "kind" = '{api}'
                     AND "externalId" = $6
                     AND "deletedAt" IS NULL"#,
                api = kind::API,
            )))
            .bind(self.project)
            .bind(self.cloud)
            .bind(ou_db_pg::StorableJson::new(&Value::Object(facts)))
            .bind(
                scrape
                    .observed_at
                    .to_rfc3339_opts(SecondsFormat::Millis, true),
            )
            .bind(is_failed)
            .bind(regional(scrape.region_name.as_deref(), &scrape.service))
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    /// `getInventorySummary`, as far as the cloud's own row holds it.
    pub(super) async fn inventory_counts(
        &self,
        pool: &PgPool,
    ) -> Result<CloudCounts, InventoryWriteError> {
        // `CAN_GIVE`: a host that is down or set aside gives nothing.
        const CAN_GIVE: &str = r#"COALESCE("status", '') <> 'down' AND COALESCE("adminState", '') NOT IN ('disabled', 'down')"#;
        let rows = sqlx::query(AssertSqlSafe(format!(
            r#"SELECT "kind",
                      COUNT(*) AS "count",
                      COUNT(*) FILTER (WHERE "status" = 'ACTIVE') AS "activeCount",
                      COUNT(*) FILTER (
                        WHERE "status" = 'down'
                          AND COALESCE("adminState", '') NOT IN ('disabled', 'down')
                      ) AS "downCount",
                      COALESCE(SUM("vcpuCapacity") FILTER (WHERE {CAN_GIVE}), 0)::float8 AS "vcpuCapacity",
                      COALESCE(SUM("vcpuAllocated") FILTER (WHERE {CAN_GIVE}), 0)::float8 AS "vcpuAllocated",
                      COALESCE(SUM("memoryCapacityBytes") FILTER (WHERE {CAN_GIVE}), 0)::float8 AS "memoryCapacity",
                      COALESCE(SUM("memoryAllocatedBytes") FILTER (WHERE {CAN_GIVE}), 0)::float8 AS "memoryAllocated",
                      COALESCE(SUM("diskCapacityBytes") FILTER (WHERE {CAN_GIVE}), 0)::float8 AS "diskCapacity",
                      COALESCE(SUM("diskAllocatedBytes") FILTER (WHERE {CAN_GIVE}), 0)::float8 AS "diskAllocated"
               FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "deletedAt" IS NULL
               GROUP BY "kind""#,
        )))
        .bind(self.project)
        .bind(self.cloud)
        .fetch_all(pool)
        .await?;
        let places = sqlx::query(AssertSqlSafe(format!(
            r#"SELECT COUNT(DISTINCT "regionName") AS "regionCount",
                      COUNT(DISTINCT "availabilityZone") FILTER (
                        WHERE "availabilityZone" <> 'internal' AND (
                          "kind" = '{hypervisor}'
                          OR ("kind" = '{service}' AND "facts"->>'family' = 'compute')
                        )
                      ) AS "availabilityZoneCount"
               FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "deletedAt" IS NULL
                 AND "kind" IN ('{api}', '{hypervisor}', '{service}')"#,
            api = kind::API,
            hypervisor = kind::HYPERVISOR,
            service = kind::SERVICE,
        )))
        .bind(self.project)
        .bind(self.cloud)
        .fetch_one(pool)
        .await?;

        let mut by_kind: HashMap<String, sqlx::postgres::PgRow> = HashMap::new();
        for row in rows {
            by_kind.insert(row.try_get("kind")?, row);
        }
        let count = |kind: &str, column: &str| -> Result<i64, sqlx::Error> {
            by_kind.get(kind).map_or(Ok(0), |row| row.try_get(column))
        };
        let sum = |kind: &str, column: &str| -> Result<f64, sqlx::Error> {
            by_kind.get(kind).map_or(Ok(0.0), |row| row.try_get(column))
        };
        let instance_count = count(kind::INSTANCE, "count")?;
        let mut columns: Vec<(&'static str, f64)> = Vec::new();
        for (column, value) in [
            ("regionCount", places.try_get::<i64, _>("regionCount")?),
            (
                "availabilityZoneCount",
                places.try_get::<i64, _>("availabilityZoneCount")?,
            ),
            ("hypervisorCount", count(kind::HYPERVISOR, "count")?),
            ("instanceCount", instance_count),
            ("activeInstanceCount", count(kind::INSTANCE, "activeCount")?),
            ("volumeCount", count(kind::VOLUME, "count")?),
            ("networkCount", count(kind::NETWORK, "count")?),
            ("routerCount", count(kind::ROUTER, "count")?),
            ("floatingIpCount", count(kind::FLOATING_IP, "count")?),
            ("projectCount", count(kind::PROJECT, "count")?),
            ("serviceCount", count(kind::SERVICE, "count")?),
            ("downServiceCount", count(kind::SERVICE, "downCount")?),
        ] {
            #[allow(clippy::cast_precision_loss)]
            columns.push((column, value as f64));
        }
        for (column, kind, sum_of) in [
            ("vcpuCapacity", kind::HYPERVISOR, "vcpuCapacity"),
            ("vcpuAllocated", kind::HYPERVISOR, "vcpuAllocated"),
            ("memoryCapacityBytes", kind::HYPERVISOR, "memoryCapacity"),
            ("memoryAllocatedBytes", kind::HYPERVISOR, "memoryAllocated"),
            ("storageCapacityBytes", kind::STORAGE_POOL, "diskCapacity"),
            ("storageUsedBytes", kind::STORAGE_POOL, "diskAllocated"),
        ] {
            columns.push((column, sum(kind, sum_of)?));
        }
        Ok(CloudCounts {
            instance_count,
            columns,
        })
    }

    /// `getInstanceCounts`: how many instances each region holds by status, and by project.
    pub(super) async fn instance_counts(
        &self,
        pool: &PgPool,
    ) -> Result<(Vec<InstanceCount>, Vec<InstanceCount>), InventoryWriteError> {
        let mut by_status = Vec::new();
        let mut by_project = Vec::new();
        for (column, only_known, counts) in [
            ("status", "", &mut by_status),
            (
                "openStackProjectId",
                r#"AND "openStackProjectId" IS NOT NULL"#,
                &mut by_project,
            ),
        ] {
            let rows = sqlx::query(AssertSqlSafe(format!(
                r#"SELECT "regionName", "{column}" AS "of", COUNT(*) AS "count"
                   FROM "OpenStackResource"
                   WHERE "projectId" = $1 AND "openStackCloudId" = $2
                     AND "kind" = '{instance}' AND "deletedAt" IS NULL {only_known}
                   GROUP BY "regionName", "{column}"
                   ORDER BY "regionName", "{column}""#,
                instance = kind::INSTANCE,
            )))
            .bind(self.project)
            .bind(self.cloud)
            .fetch_all(pool)
            .await?;
            for row in rows {
                counts.push(InstanceCount {
                    region_name: row.try_get("regionName")?,
                    of: row.try_get("of")?,
                    count: row.try_get("count")?,
                });
            }
        }
        Ok((by_status, by_project))
    }

    /// `OpenStackCloudService.updateLastSeen`: the cloud seen alive now, with what it holds.
    pub(super) async fn mark_seen(&self, pool: &PgPool, counts: Option<&CloudCounts>) {
        let mut extras: Extras = vec![("agentVersion", None)];
        match counts {
            Some(counts) => extras.extend(counts.columns.iter().map(|(column, value)| {
                let value = if column.ends_with("Bytes") {
                    int8(Some(*value)).map(MetadataValue::Bigint)
                } else {
                    int4(Some(*value)).map(MetadataValue::Integer)
                };
                (*column, value)
            })),
            None => extras.extend(CLOUD_COUNT_COLUMNS.map(|column| (column, None))),
        }
        heartbeat::write_extras(pool, &OPENSTACK_CLOUD, &self.id, &extras).await;
    }
}

/// `OPENSTACK_CLOUD_SNAPSHOT_COLUMNS`: what the cloud's own row counts.
const CLOUD_COUNT_COLUMNS: [&str; 18] = [
    "regionCount",
    "availabilityZoneCount",
    "hypervisorCount",
    "instanceCount",
    "activeInstanceCount",
    "volumeCount",
    "networkCount",
    "routerCount",
    "floatingIpCount",
    "projectCount",
    "serviceCount",
    "downServiceCount",
    "vcpuCapacity",
    "vcpuAllocated",
    "memoryCapacityBytes",
    "memoryAllocatedBytes",
    "storageCapacityBytes",
    "storageUsedBytes",
];

/// `bulkUpsert`'s statement.
fn upsert_statement(
    cloud: &Cloud,
    rows: &[PartRow<'_>],
    touch_interval: u64,
) -> QueryBuilder<Postgres> {
    let mut query = QueryBuilder::<Postgres>::new(
        r#"INSERT INTO "OpenStackResource" (
          "projectId", "openStackCloudId", "kind", "externalId",
          "name", "regionName", "availabilityZone", "hypervisorName", "openStackProjectId",
          "status", "adminState", "disabledReason", "stateChangedAt",
          "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes", "memoryAllocatedBytes",
          "diskCapacityBytes", "diskAllocatedBytes", "instanceCount",
          "facts", "metricsUpdatedAt", "lastSeenAt", "version", "createdByActorType") "#,
    );
    query.push_values(rows, |mut values, row| {
        let part = row.part;
        let short = |value: &Option<String>| value.as_deref().map(short_text);
        values
            .push_bind(cloud.project)
            .push_bind(cloud.cloud)
            .push_bind(part.kind)
            .push_bind(row.external_id.as_str())
            .push_bind(short(&part.name))
            .push_bind(short(&part.region_name))
            .push_bind(short(&part.availability_zone))
            .push_bind(short(&part.hypervisor_name))
            .push_bind(short(&part.openstack_project_id))
            .push_bind(short(&part.status))
            .push_bind(short(&part.admin_state))
            .push_bind(part.disabled_reason.as_deref().map(long_text))
            .push_bind(part.status.as_ref().map(|_| part.observed_at))
            .push_bind(int4(part.vcpu_capacity))
            .push_bind(int4(part.vcpu_allocated))
            .push_bind(int8(part.memory_capacity_bytes))
            .push_bind(int8(part.memory_allocated_bytes))
            .push_bind(int8(part.disk_capacity_bytes))
            .push_bind(int8(part.disk_allocated_bytes))
            .push_bind(int4(part.instance_count))
            .push_bind(ou_db_pg::StorableJson::new(&Value::Object(
                part.facts.clone(),
            )))
            .push_bind(part.observed_at)
            .push_bind(part.observed_at)
            .push_bind(0_i32)
            .push("'System'");
    });
    let kept: String = KEPT_COLUMNS
        .iter()
        .map(|column| {
            format!(
                r#""{column}" = COALESCE(EXCLUDED."{column}", "OpenStackResource"."{column}"), "#
            )
        })
        .collect();
    let has_new_value: String = KEPT_COLUMNS
        .iter()
        .map(|column| {
            format!(
                r#" OR (EXCLUDED."{column}" IS NOT NULL AND EXCLUDED."{column}" IS DISTINCT FROM "OpenStackResource"."{column}")"#
            )
        })
        .collect();
    query.push(format!(
        r#" ON CONFLICT ("projectId", "openStackCloudId", "kind", "externalId") DO UPDATE SET
          {kept}
          "disabledReason" = CASE
            WHEN EXCLUDED."adminState" IS NOT NULL THEN EXCLUDED."disabledReason"
            ELSE "OpenStackResource"."disabledReason"
          END,
          "stateChangedAt" = CASE
            WHEN (EXCLUDED."status" IS NOT NULL
                AND EXCLUDED."status" IS DISTINCT FROM "OpenStackResource"."status")
              OR (EXCLUDED."adminState" IS NOT NULL
                AND EXCLUDED."adminState" IS DISTINCT FROM "OpenStackResource"."adminState")
            THEN CASE
              -- An event since the last scrape already said when.
              WHEN "OpenStackResource"."stateChangedAt" > "OpenStackResource"."lastSeenAt"
              THEN "OpenStackResource"."stateChangedAt"
              ELSE EXCLUDED."lastSeenAt"
            END
            ELSE COALESCE("OpenStackResource"."stateChangedAt", EXCLUDED."stateChangedAt")
          END,
          "facts" = COALESCE("OpenStackResource"."facts", '{{}}'::jsonb) || EXCLUDED."facts"
            -- The read this one follows, which is what the stale rule measures from.
            || CASE
              WHEN EXCLUDED."facts" ? 'vouchedAt'
                AND "OpenStackResource"."facts" ? 'vouchedAt'
                AND EXCLUDED."facts"->>'vouchedAt' IS DISTINCT FROM "OpenStackResource"."facts"->>'vouchedAt'
              THEN jsonb_build_object(
                'previousVouchedAt', "OpenStackResource"."facts"->'vouchedAt',
                'previousRefreshCycleMinutes', "OpenStackResource"."facts"->'refreshCycleMinutes'
              )
              ELSE '{{}}'::jsonb
            END,
          "metricsUpdatedAt" = EXCLUDED."metricsUpdatedAt",
          "lastSeenAt" = EXCLUDED."lastSeenAt",
          "updatedAt" = now()
        WHERE EXCLUDED."lastSeenAt" >= "OpenStackResource"."lastSeenAt"
          AND (
            "OpenStackResource"."lastSeenAt" < EXCLUDED."lastSeenAt" - INTERVAL '{touch_interval} seconds'
            {has_new_value}
            OR (EXCLUDED."adminState" IS NOT NULL
              AND EXCLUDED."disabledReason" IS DISTINCT FROM "OpenStackResource"."disabledReason")
            OR ("OpenStackResource"."stateChangedAt" IS NULL
              AND EXCLUDED."stateChangedAt" IS NOT NULL)
            -- An event said when since the last write: the next scrape closes that gap.
            OR "OpenStackResource"."stateChangedAt" > "OpenStackResource"."lastSeenAt"
            -- A key set to null is a change too: it is how a fact that went away says so.
            OR (COALESCE("OpenStackResource"."facts", '{{}}'::jsonb) || EXCLUDED."facts")
              IS DISTINCT FROM "OpenStackResource"."facts"
          )"#,
    ));
    query
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_an_unchanged_row_a_third_of_the_stale_window() {
        assert_eq!(row_touch_interval(None), 300);
        assert_eq!(row_touch_interval(Some("")), 300);
        assert_eq!(row_touch_interval(Some("not a number")), 300);
        assert_eq!(row_touch_interval(Some("6")), 120);
        // Never under five minutes of window.
        assert_eq!(row_touch_interval(Some("1")), 100);
        // Never over five minutes between writes.
        assert_eq!(row_touch_interval(Some("600")), 300);
    }
}
