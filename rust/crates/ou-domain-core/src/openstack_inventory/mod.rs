//! WHAT THE PAGES OF AN OPENSTACK CLOUD READ OF ITS INVENTORY: the reads behind
//! `POST /openstack-resource/<action>/{cloudId}` (Node's `OpenStackResourceService`).
//!
//! Each read is bounded by a stated limit and goes through an index on `("projectId",
//! "openStackCloudId", "kind", ...)`, so that a cloud of hundreds of thousands of instances
//! answers about as fast as a small one. The answers' fields have the names the Dashboard reads:
//! a test holds the two to each other.

pub(crate) mod attention;
pub(crate) mod overview;
pub(crate) mod projects;
pub(crate) mod topology;

use crate::openstack_across_products::escape_like;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_openstack::health_rules::is_admin_disabled;
use ou_telemetry::inventory::openstack::{kind, STATUS_DOWN};
use serde::{Serialize, Serializer};
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::HashMap;
use uuid::Uuid;

/// Reads a struct's fields from the columns of a row.
macro_rules! from_row {
    ($name:ident { $($field:ident: $column:literal,)+ }) => {
        impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for $name {
            fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
                Ok(Self {
                    $($field: sqlx::Row::try_get(row, $column)?,)+
                })
            }
        }
    };
}
pub(crate) use from_row;

/// Every kind of part a cloud can have (`OpenStackResourceKind`).
pub(crate) const KINDS: [&str; 31] = [
    kind::API,
    kind::SERVICE,
    kind::HYPERVISOR,
    kind::INSTANCE,
    kind::FLAVOR,
    kind::IMAGE,
    kind::VOLUME,
    kind::STORAGE_POOL,
    kind::SNAPSHOT,
    kind::BACKUP,
    kind::NETWORK,
    kind::SUBNET,
    kind::ROUTER,
    kind::FLOATING_IP,
    kind::PROJECT,
    kind::DOMAIN,
    kind::CONTROL_PLANE,
    kind::STACK,
    kind::CONTAINER_CLUSTER,
    kind::BARE_METAL_NODE,
    kind::PLACEMENT_PROVIDER,
    kind::SHARE,
    kind::LOAD_BALANCER,
    kind::LOAD_BALANCER_POOL,
    kind::AMPHORA,
    kind::LISTENER,
    kind::LOAD_BALANCER_MEMBER,
    kind::DATABASE_INSTANCE,
    kind::OBJECT_CONTAINER,
    kind::DNS_ZONE,
    kind::DNS_RECORDSET,
];

/// The most rows of a kind one request reads (`OPENSTACK_ROWS_PER_READ`).
pub(crate) const ROWS_PER_READ: i64 = 1_000;
/// Hosts and workers are read whole up to here (`OPENSTACK_WHOLE_KIND_ROWS`).
const WHOLE_KIND_ROWS: i64 = 1_000;
/// Past this much of what a host has given away, somebody may need to look (`OPENSTACK_ALLOCATION_WARNING_PERCENT`).
const ALLOCATION_WARNING_PERCENT: i64 = 90;
/// The workers of which one down of several matters (`OPENSTACK_REDUNDANT_WORKERS`).
const REDUNDANT_WORKERS: [&str; 3] = ["nova-scheduler", "nova-conductor", "ironic-conductor"];

/// The cloud a page is about.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cloud<'a> {
    /// The database.
    pub(crate) pool: &'a PgPool,
    /// OneUptime's project.
    pub(crate) project_id: Uuid,
    /// The cloud.
    pub(crate) id: Uuid,
}

/// One row of a cloud's inventory, with all that the Dashboard's health rules ask of one.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PartRow {
    #[serde(rename = "_id")]
    pub(crate) id: Uuid,
    pub(crate) kind: String,
    pub(crate) external_id: String,
    pub(crate) name: Option<String>,
    pub(crate) region_name: Option<String>,
    pub(crate) availability_zone: Option<String>,
    pub(crate) hypervisor_name: Option<String>,
    pub(crate) open_stack_project_id: Option<String>,
    pub(crate) status: Option<String>,
    pub(crate) admin_state: Option<String>,
    pub(crate) disabled_reason: Option<String>,
    #[serde(serialize_with = "as_iso")]
    pub(crate) state_changed_at: Option<DateTime<Utc>>,
    pub(crate) vcpu_capacity: Option<i32>,
    pub(crate) vcpu_allocated: Option<i32>,
    pub(crate) memory_capacity_bytes: Option<i64>,
    pub(crate) memory_allocated_bytes: Option<i64>,
    pub(crate) disk_capacity_bytes: Option<i64>,
    pub(crate) disk_allocated_bytes: Option<i64>,
    pub(crate) instance_count: Option<i32>,
    pub(crate) facts: Option<Value>,
    #[serde(serialize_with = "as_iso")]
    pub(crate) last_seen_at: Option<DateTime<Utc>>,
}
from_row!(PartRow {
    id: "_id",
    kind: "kind",
    external_id: "externalId",
    name: "name",
    region_name: "regionName",
    availability_zone: "availabilityZone",
    hypervisor_name: "hypervisorName",
    open_stack_project_id: "openStackProjectId",
    status: "status",
    admin_state: "adminState",
    disabled_reason: "disabledReason",
    state_changed_at: "stateChangedAt",
    vcpu_capacity: "vcpuCapacity",
    vcpu_allocated: "vcpuAllocated",
    memory_capacity_bytes: "memoryCapacityBytes",
    memory_allocated_bytes: "memoryAllocatedBytes",
    disk_capacity_bytes: "diskCapacityBytes",
    disk_allocated_bytes: "diskAllocatedBytes",
    instance_count: "instanceCount",
    facts: "facts",
    last_seen_at: "lastSeenAt",
});

/// The columns of a [`PartRow`] (`ROW_COLUMNS`).
pub(crate) const PART_COLUMNS: &str = r#""_id", "kind", "externalId", "name", "regionName",
    "availabilityZone", "hypervisorName", "openStackProjectId", "status", "adminState",
    "disabledReason", "stateChangedAt", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
    "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes", "instanceCount", "facts",
    "lastSeenAt""#;

fn as_iso<S: Serializer>(at: &Option<DateTime<Utc>>, serializer: S) -> Result<S::Ok, S::Error> {
    at.map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
        .serialize(serializer)
}

impl PartRow {
    /// A fact that is a text.
    pub(crate) fn fact(&self, name: &str) -> Option<&str> {
        self.facts.as_ref()?.get(name)?.as_str()
    }

    /// `up`, `down`, or `disabled` by somebody (`OpenStackRowState`).
    pub(crate) fn state(&self) -> &'static str {
        if is_admin_disabled(self.admin_state.as_deref()) {
            "disabled"
        } else if self.status.as_deref() == Some(STATUS_DOWN) {
            "down"
        } else {
            "up"
        }
    }
}

/// How many hosts or workers of one state a very large cloud has beside those that were read
/// (`OpenStackRowsLeftOut`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RowsLeftOut {
    kind: String,
    region_name: Option<String>,
    /// A worker's binary, and whose it is. A host is counted by neither.
    name: Option<String>,
    family: Option<String>,
    state: String,
    count: i64,
}
from_row!(RowsLeftOut {
    kind: "kind",
    region_name: "regionName",
    name: "name",
    family: "family",
    state: "state",
    count: "count",
});

/// What a read of hosts, workers or what a cloud stands on brought.
#[derive(Debug, Default)]
pub(crate) struct WholeKind {
    pub(crate) rows: Vec<PartRow>,
    pub(crate) left_out: Vec<RowsLeftOut>,
}

impl WholeKind {
    /// How many there are, read or not.
    fn total(&self) -> i64 {
        i64::try_from(self.rows.len()).unwrap_or(i64::MAX)
            + self.left_out.iter().map(|group| group.count).sum::<i64>()
    }
}

/// Hosts, workers or what a cloud stands on, for a page that has to count them
/// (`readWholeKind`): all of them up to [`WHOLE_KIND_ROWS`]. Past that, of hosts and workers, the
/// ones a person could need to read, down first, and how many others there are by state. Those are
/// never fewer than the rules need: a worker of which one down of several matters is always read,
/// and so is a host past an allocation line. A search brings what it finds, wherever that is.
pub(crate) async fn read_whole_kind(
    cloud: Cloud<'_>,
    part_kind: &str,
    region_name: Option<&str>,
    search: Option<&str>,
) -> Result<WholeKind, sqlx::Error> {
    const SCOPE: &str = r#""OpenStackResource"
        WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = $3 AND "deletedAt" IS NULL
          AND ($4::text IS NULL OR "regionName" = $4)"#;
    const STATE: &str = r#"CASE
        WHEN COALESCE("adminState", '') IN ('disabled', 'down') THEN 'disabled'
        WHEN "status" = 'down' THEN 'down' ELSE 'up' END"#;

    let all: Vec<PartRow> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT {PART_COLUMNS} FROM {SCOPE}
           ORDER BY "name" ASC NULLS LAST, "externalId" ASC LIMIT $5"#
    )))
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(part_kind)
    .bind(region_name)
    .bind(WHOLE_KIND_ROWS + 1)
    .fetch_all(cloud.pool)
    .await?;
    let is_host = part_kind == kind::HYPERVISOR;
    let is_whole = i64::try_from(all.len()).is_ok_and(|read| read <= WHOLE_KIND_ROWS);
    if is_whole || !(is_host || part_kind == kind::SERVICE) {
        return Ok(WholeKind {
            rows: all,
            left_out: Vec::new(),
        });
    }

    let rows: Vec<PartRow> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT {PART_COLUMNS} FROM {SCOPE}
             AND ({STATE} <> 'up'
               OR ("kind" = 'Hypervisor' AND (
                 "vcpuAllocated"::bigint * 100 > "vcpuCapacity"::bigint * $6
                 OR "memoryAllocatedBytes"::numeric * 100 > "memoryCapacityBytes"::numeric * $6
                 OR "diskAllocatedBytes"::numeric * 100 > "diskCapacityBytes"::numeric * $6))
               OR ("kind" = 'Service' AND "name" = ANY($7))
               OR "name" ILIKE $8 OR "facts"->>'host' ILIKE $8)
           ORDER BY CASE WHEN "status" = 'down' THEN 0 ELSE 1 END, "name" ASC NULLS LAST,
             "externalId" ASC
           LIMIT $5"#
    )))
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(part_kind)
    .bind(region_name)
    .bind(WHOLE_KIND_ROWS)
    .bind(ALLOCATION_WARNING_PERCENT)
    .bind(&REDUNDANT_WORKERS[..])
    // `ILIKE NULL` is never true: no search finds nothing.
    .bind(search.map(|text| format!("%{}%", escape_like(text))))
    .fetch_all(cloud.pool)
    .await?;

    let grouped_by = if is_host { "NULL::text" } else { r#""name""# };
    let family = if is_host {
        "NULL::text"
    } else {
        r#""facts"->>'family'"#
    };
    let mut left_out: Vec<RowsLeftOut> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT $3::text AS "kind", "regionName", {grouped_by} AS "name", {family} AS "family",
                  {STATE} AS "state", COUNT(*) AS "count"
           FROM {SCOPE}
           GROUP BY 2, 3, 4, 5 ORDER BY 2 NULLS FIRST, 3 NULLS FIRST, 4 NULLS FIRST, 5"#
    )))
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(part_kind)
    .bind(region_name)
    .fetch_all(cloud.pool)
    .await?;

    // What was read comes off what was counted, and what is left is what a page did not get.
    type Group<'a> = (Option<&'a str>, Option<&'a str>, Option<&'a str>, &'a str);
    let mut read: HashMap<Group<'_>, i64> = HashMap::new();
    for row in &rows {
        let (name, family) = if is_host {
            (None, None)
        } else {
            (row.name.as_deref(), row.fact("family"))
        };
        *read
            .entry((row.region_name.as_deref(), name, family, row.state()))
            .or_default() += 1;
    }
    for group in &mut left_out {
        let key = (
            group.region_name.as_deref(),
            group.name.as_deref(),
            group.family.as_deref(),
            group.state.as_str(),
        );
        group.count -= read.get(&key).copied().unwrap_or(0);
    }
    left_out.retain(|group| group.count > 0);
    Ok(WholeKind { rows, left_out })
}

/// Which rows of a kind [`rows_after`] reads.
#[derive(Debug, Default)]
pub(crate) struct RowsQuery<'a> {
    pub(crate) kind: &'a str,
    /// The row the last read stopped at.
    pub(crate) after_external_id: Option<&'a str>,
    pub(crate) region_name: Option<&'a str>,
    pub(crate) status: Option<&'a str>,
    pub(crate) limit: i64,
}

/// A page of one kind's rows and where the next begins.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RowsPage {
    rows: Vec<PartRow>,
    next_external_id: Option<String>,
}

/// `getRowsAfter`: a cloud's rows of one kind in the order of their IDs, from after the one a read
/// stopped at, for what walks a whole kind. One unique index serves any depth, so that the last
/// page costs what the first does.
pub(crate) async fn rows_after(
    cloud: Cloud<'_>,
    query: &RowsQuery<'_>,
) -> Result<RowsPage, sqlx::Error> {
    let limit = query.limit.clamp(1, ROWS_PER_READ);
    let mut rows: Vec<PartRow> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT {PART_COLUMNS} FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = $3
             AND "deletedAt" IS NULL AND "externalId" > COALESCE($4, '')
             AND ($5::text IS NULL OR "regionName" = $5)
             AND ($6::text IS NULL OR "status" = $6)
           ORDER BY "externalId" ASC
           LIMIT $7"#
    )))
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(query.kind)
    .bind(query.after_external_id)
    .bind(query.region_name)
    .bind(query.status)
    .bind(limit + 1)
    .fetch_all(cloud.pool)
    .await?;
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    let next_external_id = rows
        .last()
        .filter(|_| has_more)
        .map(|row| row.external_id.clone());
    Ok(RowsPage {
        rows,
        next_external_id,
    })
}

/// One part of a cloud, by what OpenStack calls it.
pub(crate) async fn read_part(
    cloud: Cloud<'_>,
    part_kind: &str,
    external_id: &str,
) -> Result<Option<PartRow>, sqlx::Error> {
    sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT {PART_COLUMNS} FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = $3
             AND "externalId" = $4 AND "deletedAt" IS NULL"#
    )))
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(part_kind)
    .bind(external_id)
    .fetch_optional(cloud.pool)
    .await
}

/// The names of these of a cloud's projects, for as many as its inventory names.
async fn project_names(
    cloud: Cloud<'_>,
    ids: &[&str],
) -> Result<HashMap<String, String>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let named: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "externalId", "name" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = 'Project'
             AND "externalId" = ANY($3) AND "name" <> '' AND "deletedAt" IS NULL"#,
    )
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(ids)
    .fetch_all(cloud.pool)
    .await?;
    Ok(named.into_iter().collect())
}
