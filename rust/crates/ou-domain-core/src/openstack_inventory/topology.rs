//! What the map of a cloud is drawn from (`getTopologyRead`): the whole of it up to
//! [`FULL_PART_LIMIT`] parts, and past that its structure, what may need someone and what that
//! takes with it.

use super::attention::{attention, Question};
use super::{from_row, project_names, read_whole_kind, Cloud, PartRow, PART_COLUMNS};
use chrono::{DateTime, Utc};
use ou_telemetry::inventory::openstack::kind;
use serde::Serialize;
use sqlx::AssertSqlSafe;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The most parts a map is drawn of as they are (`OPENSTACK_TOPOLOGY_FULL_PART_LIMIT`).
const FULL_PART_LIMIT: i64 = 5_000;
/// The most hosts, APIs, pools and networks to the outside of a larger one
/// (`OPENSTACK_TOPOLOGY_STRUCTURE_LIMIT`).
const STRUCTURE_LIMIT: i64 = 20_000;
/// The most parts of a kind that may need someone, and routers, of a larger one
/// (`OPENSTACK_TOPOLOGY_FAILED_PER_KIND`).
const FAILED_PER_KIND: i64 = 2_000;
/// The most instances on hosts that are down, and volumes of what is drawn
/// (`OPENSTACK_TOPOLOGY_AFFECTED_INSTANCES`).
const AFFECTED_LIMIT: i64 = 2_000;

/// What the map draws: a flavor or an image is no part of where anything runs.
const DRAWN_KINDS: [&str; 16] = [
    kind::API,
    kind::SERVICE,
    kind::HYPERVISOR,
    kind::INSTANCE,
    kind::VOLUME,
    kind::STORAGE_POOL,
    kind::SHARE,
    kind::LOAD_BALANCER,
    kind::DATABASE_INSTANCE,
    kind::OBJECT_CONTAINER,
    kind::DNS_ZONE,
    kind::DNS_RECORDSET,
    kind::NETWORK,
    kind::SUBNET,
    kind::ROUTER,
    kind::FLOATING_IP,
];

/// How many instances a host holds.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct InstancesOnHost {
    region_name: Option<String>,
    hypervisor_name: String,
    instance_count: i64,
}
from_row!(InstancesOnHost {
    region_name: "regionName",
    hypervisor_name: "hypervisorName",
    instance_count: "instanceCount",
});

/// What the map is drawn from (`OpenStackTopologyAnswer`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Topology {
    rows: Vec<PartRow>,
    /// How many of each kind there are, which the rows can be fewer than.
    totals_by_kind: BTreeMap<String, i64>,
    instances_by_host: Vec<InstancesOnHost>,
    /// Whether the cloud is too large to be drawn whole.
    is_summarized: bool,
    project_names: HashMap<String, String>,
}

/// The parts of a cloud, or of a region and what belongs to none.
struct Map<'a> {
    cloud: Cloud<'a>,
    region_name: Option<&'a str>,
    rows: Vec<PartRow>,
    /// The rows that are there, by kind and ID: none is drawn twice.
    drawn: HashSet<(String, String)>,
}

/// The rows a [`Map`] reads, `$3` being its region.
const IN_REGION: &str = r#""OpenStackResource"
    WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "deletedAt" IS NULL
      AND ($3::text IS NULL OR "regionName" = $3 OR "regionName" IS NULL)"#;

impl Map<'_> {
    fn draw(&mut self, rows: Vec<PartRow>) {
        for row in rows {
            if self
                .drawn
                .insert((row.kind.clone(), row.external_id.clone()))
            {
                self.rows.push(row);
            }
        }
    }

    /// Reads and draws the parts of these kinds that `condition` names, `$5` and `$6` being the
    /// texts it asks for.
    async fn read(
        &mut self,
        kinds: &[&str],
        condition: &str,
        texts: [&[Option<String>]; 2],
        limit: i64,
    ) -> Result<(), sqlx::Error> {
        let rows = sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT {PART_COLUMNS} FROM {IN_REGION} AND "kind" = ANY($4) AND {condition}
               ORDER BY array_position($4, "kind"::text), "externalId" ASC LIMIT $7"#
        )))
        .bind(self.cloud.project_id)
        .bind(self.cloud.id)
        .bind(self.region_name)
        .bind(kinds)
        .bind(texts[0])
        .bind(texts[1])
        .bind(limit)
        .fetch_all(self.cloud.pool)
        .await?;
        self.draw(rows);
        Ok(())
    }

    /// What a cloud too large to be drawn whole is drawn as.
    async fn read_a_large_cloud(&mut self, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
        // The structure, which is what everything hangs from.
        for part_kind in [kind::API, kind::HYPERVISOR, kind::STORAGE_POOL] {
            self.read(&[part_kind], "TRUE", [&[], &[]], STRUCTURE_LIMIT)
                .await?;
        }
        // Thousands of workers that say nothing would hide those that do.
        let workers = read_whole_kind(self.cloud, kind::SERVICE, self.region_name, None).await?;
        self.draw(workers.rows);
        self.read(
            &[kind::NETWORK],
            r#""facts"->>'isExternal' = 'true'"#,
            [&[], &[]],
            STRUCTURE_LIMIT,
        )
        .await?;
        self.read(&[kind::ROUTER], "TRUE", [&[], &[]], FAILED_PER_KIND)
            .await?;

        // What may need someone, asked as the Overview asks it, so that the two say the same.
        let mut failed = attention(
            self.cloud,
            Question {
                region_name: self.region_name,
                project_ids: None,
                rows_per_kind: FAILED_PER_KIND,
            },
            now,
        )
        .await?;
        failed.rows.retain(|row| row.kind != kind::PROJECT);
        self.draw(failed.rows);

        // And what that takes with it. Two regions can each have a host of one name.
        let (regions, names): (Vec<Option<String>>, Vec<Option<String>>) = self
            .rows
            .iter()
            .filter(|row| row.kind == kind::HYPERVISOR && row.state() == "down")
            .filter(|row| row.hypervisor_name.is_some())
            .map(|row| (row.region_name.clone(), row.hypervisor_name.clone()))
            .unzip();
        if !names.is_empty() {
            self.read(
                &[kind::INSTANCE],
                r#""hypervisorName" = ANY($6) AND EXISTS (
                     SELECT 1 FROM unnest($5::text[], $6::text[]) AS host("region", "name")
                     WHERE host."name" = "hypervisorName"
                       AND host."region" IS NOT DISTINCT FROM "regionName")"#,
                [&regions, &names],
                AFFECTED_LIMIT,
            )
            .await?;
        }
        let instances: Vec<Option<String>> = self
            .rows
            .iter()
            .filter(|row| row.kind == kind::INSTANCE)
            .map(|row| Some(row.external_id.clone()))
            .collect();
        if !instances.is_empty() {
            self.read(
                &[kind::VOLUME],
                r#""facts"->>'attachedToInstance' = ANY($5)"#,
                [&instances, &[]],
                AFFECTED_LIMIT,
            )
            .await?;
        }
        Ok(())
    }
}

/// `getTopologyRead`: what a cloud's map, or that of one region, is drawn from.
pub(crate) async fn topology(
    cloud: Cloud<'_>,
    region_name: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Topology, sqlx::Error> {
    let totals: Vec<(String, i64)> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT "kind", COUNT(*) FROM {IN_REGION} GROUP BY 1"#
    )))
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(region_name)
    .fetch_all(cloud.pool)
    .await?;
    let totals_by_kind: BTreeMap<String, i64> = totals.into_iter().collect();
    let drawable: i64 = DRAWN_KINDS
        .iter()
        .filter_map(|part_kind| totals_by_kind.get(*part_kind))
        .sum();
    let is_summarized = drawable > FULL_PART_LIMIT;

    let mut map = Map {
        cloud,
        region_name,
        rows: Vec::new(),
        drawn: HashSet::new(),
    };
    if is_summarized {
        map.read_a_large_cloud(now).await?;
    } else {
        map.read(&DRAWN_KINDS, "TRUE", [&[], &[]], FULL_PART_LIMIT)
            .await?;
    }

    let instances_by_host = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT "regionName", "hypervisorName", COUNT(*) AS "instanceCount" FROM {IN_REGION}
             AND "kind" = 'Instance' AND "hypervisorName" IS NOT NULL
           GROUP BY 1, 2 ORDER BY 1 NULLS FIRST, 2"#
    )))
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(region_name)
    .fetch_all(cloud.pool)
    .await?;
    let owners: HashSet<&str> = map
        .rows
        .iter()
        .filter_map(|row| row.open_stack_project_id.as_deref())
        .collect();
    let owners: Vec<&str> = owners.into_iter().collect();
    let project_names = project_names(cloud, &owners).await?;
    Ok(Topology {
        rows: map.rows,
        totals_by_kind,
        instances_by_host,
        is_summarized,
        project_names,
    })
}
