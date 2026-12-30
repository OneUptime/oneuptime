//! WHAT A PART OF AN OPENSTACK CLOUD TAKES WITH IT, READ: Node's
//! `OpenStackResourceService.getBlastRadius` (its counts, project by project, plus the stacks and
//! clusters a part belongs to, the amphorae and load balancers on a host, and what it reaches
//! beyond the cloud), `OpenStackAlertContext.read` (probable causes, busiest instances from
//! ClickHouse, check findings, region-wide reach, and Markdown rendering), and
//! `OpenStackMaintenanceReach.read`, what the hosts and zones a maintenance event is on hold.

use crate::network_site_rollup::in_progress_maintenance_state_ids;
use crate::openstack_across_products::{get_reach_of_part, ReachOfPartInput};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement,
};
use ou_db_pg::DbError;
/// What the rules on the projects and domains a record reaches add to it, for the crates that
/// open records on a cloud's parts.
pub use ou_model_hooks::openstack_scoped_rules;
use ou_model_hooks::openstack_scoped_rules::ReachedProject;
use ou_openstack::alert_context::{
    alert_context_to_markdown, description_with_alert_context, is_check_monitor, part_of_series,
    project_of_series, read_label, region_wide_of_part, AlertContextMarkdown, RegionWide,
};
use ou_openstack::blast_radius::{
    build_blast_radius, describe_holdings, merge_blast_radii, BlastRadius, BlastRadiusOwner, Count,
    CountByProject, BLAST_RADIUS_PROJECT_LIMIT,
};
use ou_openstack::check_findings::{check_findings, CheckFindings};
use ou_openstack::control_plane::{probable_causes, ControlPlaneRow, ProbableCause};
use ou_openstack::health_rules::short_host_name;
use ou_openstack::instance_metrics::{
    is_hypervisor_usage_monitor, merge_instance_usage, rank_instances_by_cpu, BusyInstance,
    BUSIEST_INSTANCES_IN_AN_ALERT, BUSIEST_INSTANCES_WINDOW_MINUTES, HYPERVISOR_ATTRIBUTE,
    INSTANCE_ID_ATTRIBUTE, INSTANCE_METRIC_CPU_CONTENTION, INSTANCE_METRIC_CPU_USAGE,
    INSTANCE_METRIC_CPU_UTILIZATION, INSTANCE_METRIC_MEMORY_RESIDENT,
};
use ou_openstack::js::parse_int;
use ou_openstack::links::stack_name_of_server;
/// The machine a host's name means, for the crates that ask what an event is on.
pub use ou_openstack::maintenance_part::machine_of_host;
use ou_openstack::maintenance_part::{
    read_maintenance_parts, MaintenancePart, MaintenancePartKind,
};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How many rows one read of a project's things holds (`LIMIT_PER_PROJECT`).
const ROWS_PER_PROJECT: i64 = 10_000;
/// Maximum instances scanned on a hypervisor to find Magnum clusters (`INSTANCES_READ_FOR_THEIR_CLUSTER`).
const INSTANCES_READ_FOR_THEIR_CLUSTER: i64 = 5_000;
/// Maximum ControlPlane rows read per cloud (`OPENSTACK_CONTROL_PLANE_ROWS_READ`).
const CONTROL_PLANE_ROWS_READ: i64 = 500;

/// A part of a cloud, as its row says it (`getBlastRadius`'s `part`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReachPart {
    /// Its kind (`OpenStackResourceKind`).
    pub kind: String,
    /// Its name.
    pub name: Option<String>,
    /// Its region.
    pub region_name: Option<String>,
    /// A hypervisor's name, or an instance's host.
    pub hypervisor_name: Option<String>,
    /// Its row's id.
    pub external_id: Option<String>,
    /// Everything else its row says.
    pub facts: Option<Value>,
}

/// One value a count's condition binds after the project and the cloud.
#[derive(Debug, Clone)]
enum Bind {
    /// A text, or none.
    Text(Option<String>),
    /// A list of texts.
    Texts(Vec<String>),
}

/// The reads of one part's radius.
struct Radius<'a> {
    pool: &'a PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    region_name: Option<String>,
    counts: Vec<CountByProject>,
}

impl Radius<'_> {
    /// `countByProject`: how many of a kind each project holds, of the rows `condition` names.
    async fn count_by_project(
        &self,
        kind: &str,
        condition: &str,
        binds: Vec<Bind>,
    ) -> Result<Vec<(Option<String>, f64)>, sqlx::Error> {
        let query = format!(
            r#"SELECT "openStackProjectId" AS "projectId", COUNT(*)::text AS "count"
               FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "openStackCloudId" = $2
                 AND "kind" = '{kind}' AND "deletedAt" IS NULL
                 AND {condition}
               GROUP BY "openStackProjectId""#
        );
        let mut statement = sqlx::query(sqlx::AssertSqlSafe(query))
            .bind(self.project_id)
            .bind(self.cloud_id);
        for bind in binds {
            statement = match bind {
                Bind::Text(text) => statement.bind(text),
                Bind::Texts(texts) => statement.bind(texts),
            };
        }
        statement
            .fetch_all(self.pool)
            .await?
            .iter()
            .map(|row| -> Result<(Option<String>, f64), sqlx::Error> {
                let count: Option<String> = row.try_get("count")?;
                Ok((
                    row.try_get("projectId")?,
                    parse_int(count.as_deref().unwrap_or("")),
                ))
            })
            .collect()
    }

    async fn count(
        &mut self,
        count: Count,
        kind: &str,
        condition: &str,
        binds: Vec<Bind>,
    ) -> Result<(), sqlx::Error> {
        let by_project = self.count_by_project(kind, condition, binds).await?;
        self.counts.push((count, by_project));
        Ok(())
    }

    /// `instancesOn`: the instances on a host.
    async fn instances_on(&mut self, hypervisor_name: &str) -> Result<(), sqlx::Error> {
        let region = self.region_name.clone();
        self.count(
            Count::Instance,
            "Instance",
            r#""hypervisorName" = $3 AND "regionName" IS NOT DISTINCT FROM $4"#,
            vec![
                Bind::Text(Some(hypervisor_name.to_string())),
                Bind::Text(region),
            ],
        )
        .await
    }

    /// `loadBalancersOn`: the load balancers the amphorae on a host carry. An amphora is an
    /// instance, in Octavia's own project, so the instances a host holds hide them.
    async fn load_balancers_on(&mut self, hypervisor_name: &str) -> Result<(), sqlx::Error> {
        let region = self.region_name.clone();
        self.count(
            Count::LoadBalancer,
            "LoadBalancer",
            r#""externalId" IN (
                 SELECT amphora."facts"->>'loadBalancerId'
                 FROM "OpenStackResource" AS amphora
                 JOIN "OpenStackResource" AS instance
                   ON instance."projectId" = amphora."projectId"
                  AND instance."openStackCloudId" = amphora."openStackCloudId"
                  AND instance."kind" = 'Instance'
                  AND instance."deletedAt" IS NULL
                  AND instance."externalId" = amphora."facts"->>'computeId'
                 WHERE amphora."projectId" = $1 AND amphora."openStackCloudId" = $2
                   AND amphora."kind" = 'Amphora'
                   AND amphora."deletedAt" IS NULL
                   AND instance."hypervisorName" = $3
                   AND instance."regionName" IS NOT DISTINCT FROM $4
               ) AND "regionName" IS NOT DISTINCT FROM $4"#,
            vec![
                Bind::Text(Some(hypervisor_name.to_string())),
                Bind::Text(region),
            ],
        )
        .await
    }

    /// `floatingIpsThrough`: the floating IPs routed through these routers.
    async fn floating_ips_through(&mut self, router_ids: Vec<String>) -> Result<(), sqlx::Error> {
        if router_ids.is_empty() {
            return Ok(());
        }
        self.count(
            Count::FloatingIp,
            "FloatingIp",
            r#""facts"->>'routerId' = ANY($3::text[])"#,
            vec![Bind::Texts(router_ids)],
        )
        .await
    }

    /// `finish`: the radius, its projects named from their rows.
    async fn finish(
        self,
        is_known: bool,
        include_every_project: bool,
    ) -> Result<BlastRadius, sqlx::Error> {
        let mut project_ids: Vec<String> = Vec::new();
        for (_, by_project) in &self.counts {
            for id in by_project.iter().filter_map(|(id, _)| id.as_deref()) {
                if !id.is_empty() && !project_ids.iter().any(|known| known == id) {
                    project_ids.push(id.to_string());
                }
            }
        }
        let mut names: HashMap<String, String> = HashMap::new();
        let mut domains: HashMap<String, String> = HashMap::new();
        if !project_ids.is_empty() {
            let rows = sqlx::query(
                r#"SELECT "externalId", "name", "facts"->>'domainId' AS "domainId"
                   FROM "OpenStackResource"
                   WHERE "projectId" = $1 AND "openStackCloudId" = $2
                     AND "kind" = 'Project'
                     AND "externalId" = ANY($3::text[]) AND "deletedAt" IS NULL"#,
            )
            .bind(self.project_id)
            .bind(self.cloud_id)
            .bind(&project_ids)
            .fetch_all(self.pool)
            .await?;
            for row in rows {
                let id: String = row.try_get("externalId")?;
                if let Some(name) = row
                    .try_get::<Option<String>, _>("name")?
                    .filter(|name| !name.is_empty())
                {
                    names.insert(id.clone(), name);
                }
                if let Some(domain) = row
                    .try_get::<Option<String>, _>("domainId")?
                    .filter(|domain| !domain.is_empty())
                {
                    domains.insert(id, domain);
                }
            }
        }
        Ok(build_blast_radius(
            &self.counts,
            &names,
            &domains,
            is_known,
            include_every_project,
        ))
    }
}

async fn owner_rows(
    rows: Vec<sqlx::postgres::PgRow>,
) -> Result<Vec<BlastRadiusOwner>, sqlx::Error> {
    let mut owners = Vec::with_capacity(rows.len());
    for row in rows {
        owners.push(BlastRadiusOwner {
            kind: row.try_get("kind")?,
            external_id: row.try_get("externalId")?,
            name: row.try_get("name")?,
            status: row.try_get("status")?,
        });
    }
    Ok(owners)
}

async fn read_magnum_clusters_of_servers(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    region_name: Option<&str>,
    server_names: &[Option<String>],
) -> Result<Vec<BlastRadiusOwner>, sqlx::Error> {
    let stack_names: Vec<String> = server_names
        .iter()
        .filter_map(|name| stack_name_of_server(name.as_deref()))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if stack_names.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT cluster."kind", cluster."externalId", cluster."name", cluster."status"
           FROM "OpenStackResource" AS cluster
           JOIN "OpenStackResource" AS stack
             ON stack."projectId" = cluster."projectId"
            AND stack."openStackCloudId" = cluster."openStackCloudId"
            AND stack."regionName" IS NOT DISTINCT FROM cluster."regionName"
            AND stack."kind" = 'Stack'
            AND stack."deletedAt" IS NULL
            AND stack."externalId" = cluster."facts"->>'stackId'
           WHERE cluster."projectId" = $1 AND cluster."openStackCloudId" = $2
             AND cluster."kind" = 'ContainerCluster'
             AND cluster."deletedAt" IS NULL
             AND cluster."regionName" IS NOT DISTINCT FROM $3
             AND stack."name" = ANY($4::text[])
           ORDER BY cluster."name", cluster."externalId"
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(region_name)
    .bind(&stack_names)
    .bind(BLAST_RADIUS_PROJECT_LIMIT as i64)
    .fetch_all(pool)
    .await?;
    owner_rows(rows).await
}

async fn read_stacks_owning(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    fact: &str,
    external_id: Option<&str>,
) -> Result<Vec<BlastRadiusOwner>, sqlx::Error> {
    let Some(external_id) = external_id.filter(|id| !id.is_empty()) else {
        return Ok(Vec::new());
    };
    let sql = format!(
        r#"SELECT "kind", "externalId", "name", "status" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Stack' AND "deletedAt" IS NULL
             AND "facts"->'{fact}' ? $3
           ORDER BY "name", "externalId"
           LIMIT $4"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(cloud_id)
        .bind(external_id)
        .bind(BLAST_RADIUS_PROJECT_LIMIT as i64)
        .fetch_all(pool)
        .await?;
    owner_rows(rows).await
}

async fn read_clusters_of_stack(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    stack_id: &str,
) -> Result<Vec<BlastRadiusOwner>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "kind", "externalId", "name", "status" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'ContainerCluster'
             AND "deletedAt" IS NULL
             AND "facts"->>'stackId' = $3
           LIMIT 2"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(stack_id)
    .fetch_all(pool)
    .await?;
    if rows.len() == 1 {
        owner_rows(rows).await
    } else {
        Ok(Vec::new())
    }
}

async fn read_stacks_by_id(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    stack_ids: &[String],
) -> Result<Vec<BlastRadiusOwner>, sqlx::Error> {
    if stack_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT "kind", "externalId", "name", "status" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Stack'
             AND "deletedAt" IS NULL
             AND "externalId" = ANY($3::text[])"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(stack_ids)
    .fetch_all(pool)
    .await?;
    owner_rows(rows).await
}

async fn hypervisor_blast_radius(
    mut radius: Radius<'_>,
    part: &ReachPart,
    hypervisor_name: Option<&str>,
    include_every_project: bool,
) -> Result<BlastRadius, sqlx::Error> {
    let (pool, project_id, cloud_id) = (radius.pool, radius.project_id, radius.cloud_id);
    let (server_names, amphorae, load_balancers) = if let Some(hv) = hypervisor_name {
        radius.instances_on(hv).await?;
        radius.load_balancers_on(hv).await?;
        let names: Vec<Option<String>> = sqlx::query_scalar(
            r#"SELECT "name" FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "openStackCloudId" = $2
                 AND "kind" = 'Instance' AND "deletedAt" IS NULL
                 AND "hypervisorName" = $3 AND "regionName" IS NOT DISTINCT FROM $4
               LIMIT $5"#,
        )
        .bind(project_id)
        .bind(cloud_id)
        .bind(hv)
        .bind(part.region_name.as_deref())
        .bind(INSTANCES_READ_FOR_THEIR_CLUSTER)
        .fetch_all(pool)
        .await?;
        let amphora_rows = sqlx::query(
            r#"SELECT amphora."kind", amphora."externalId", amphora."name", amphora."status"
               FROM "OpenStackResource" AS amphora
               JOIN "OpenStackResource" AS instance
                 ON instance."projectId" = amphora."projectId"
                AND instance."openStackCloudId" = amphora."openStackCloudId"
                AND instance."kind" = 'Instance'
                AND instance."deletedAt" IS NULL
                AND instance."externalId" = amphora."facts"->>'computeId'
               WHERE amphora."projectId" = $1 AND amphora."openStackCloudId" = $2
                 AND amphora."kind" = 'Amphora'
                 AND amphora."deletedAt" IS NULL
                 AND instance."hypervisorName" = $3
                 AND instance."regionName" IS NOT DISTINCT FROM $4
               ORDER BY amphora."externalId"
               LIMIT $5"#,
        )
        .bind(project_id)
        .bind(cloud_id)
        .bind(hv)
        .bind(part.region_name.as_deref())
        .bind(BLAST_RADIUS_PROJECT_LIMIT as i64)
        .fetch_all(pool)
        .await?;
        let lb_rows = sqlx::query(
            r#"SELECT lb."kind", lb."externalId", lb."name", lb."status"
               FROM "OpenStackResource" AS lb
               WHERE lb."projectId" = $1 AND lb."openStackCloudId" = $2
                 AND lb."kind" = 'LoadBalancer'
                 AND lb."deletedAt" IS NULL
                 AND lb."regionName" IS NOT DISTINCT FROM $4
                 AND lb."externalId" IN (
                   SELECT amphora."facts"->>'loadBalancerId'
                   FROM "OpenStackResource" AS amphora
                   JOIN "OpenStackResource" AS instance
                     ON instance."projectId" = amphora."projectId"
                    AND instance."openStackCloudId" = amphora."openStackCloudId"
                    AND instance."kind" = 'Instance'
                    AND instance."deletedAt" IS NULL
                    AND instance."externalId" = amphora."facts"->>'computeId'
                   WHERE amphora."projectId" = $1 AND amphora."openStackCloudId" = $2
                     AND amphora."kind" = 'Amphora'
                     AND amphora."deletedAt" IS NULL
                     AND instance."hypervisorName" = $3
                     AND instance."regionName" IS NOT DISTINCT FROM $4
                 )
               ORDER BY lb."name", lb."externalId"
               LIMIT $5"#,
        )
        .bind(project_id)
        .bind(cloud_id)
        .bind(hv)
        .bind(part.region_name.as_deref())
        .bind(BLAST_RADIUS_PROJECT_LIMIT as i64)
        .fetch_all(pool)
        .await?;
        (
            names,
            owner_rows(amphora_rows).await?,
            owner_rows(lb_rows).await?,
        )
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };
    let magnum_clusters = read_magnum_clusters_of_servers(
        pool,
        project_id,
        cloud_id,
        part.region_name.as_deref(),
        &server_names,
    )
    .await?;
    let mut result = radius.finish(true, include_every_project).await?;
    result.amphorae = Some(amphorae);
    result.load_balancers = Some(load_balancers);
    result.magnum_clusters = Some(magnum_clusters);
    Ok(result)
}

async fn l3_agent_blast_radius(
    mut radius: Radius<'_>,
    agent_id: &str,
    include_every_project: bool,
) -> Result<BlastRadius, sqlx::Error> {
    let routers = sqlx::query(
        r#"SELECT "externalId", "openStackProjectId", "facts" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Router' AND "deletedAt" IS NULL
             AND "facts"->'l3Agents' ? $3"#,
    )
    .bind(radius.project_id)
    .bind(radius.cloud_id)
    .bind(agent_id)
    .fetch_all(radius.pool)
    .await?;
    // A router no other agent that is alive and up holds goes down with this one.
    let mut stranded: Vec<(String, Option<String>)> = Vec::new();
    for router in &routers {
        let facts: Option<Value> = router.try_get("facts")?;
        let held_elsewhere = facts
            .as_ref()
            .and_then(|facts| facts.get("l3Agents"))
            .and_then(Value::as_object)
            .is_some_and(|agents| {
                agents.iter().any(|(id, agent)| {
                    id != agent_id
                        && agent.get("isAlive") == Some(&Value::Bool(true))
                        && agent.get("isAdminUp") == Some(&Value::Bool(true))
                })
            });
        if !held_elsewhere {
            stranded.push((
                router.try_get("externalId")?,
                router.try_get("openStackProjectId")?,
            ));
        }
    }
    let mut by_project: Vec<(Option<String>, f64)> = Vec::new();
    for (_, project) in &stranded {
        match by_project.iter_mut().find(|(known, _)| known == project) {
            Some(entry) => entry.1 += 1.0,
            None => by_project.push((project.clone(), 1.0)),
        }
    }
    radius.counts.push((Count::Router, by_project));
    radius
        .floating_ips_through(stranded.into_iter().map(|(id, _)| id).collect())
        .await?;
    radius.finish(true, include_every_project).await
}

async fn storage_pool_blast_radius(
    mut radius: Radius<'_>,
    part: &ReachPart,
    include_every_project: bool,
) -> Result<BlastRadius, sqlx::Error> {
    let pool_name = part.name.clone().unwrap_or_default();
    let region = part.region_name.clone();
    radius
        .count(
            Count::Volume,
            "Volume",
            r#""facts"->>'pool' = $3 AND "regionName" IS NOT DISTINCT FROM $4"#,
            vec![
                Bind::Text(Some(pool_name.clone())),
                Bind::Text(region.clone()),
            ],
        )
        .await?;
    let found = radius
        .counts
        .first()
        .is_some_and(|(_, by_project)| !by_project.is_empty());
    if found {
        // What those volumes are attached to, which lose their disks with them.
        let instances = sqlx::query(
            r#"SELECT instance."openStackProjectId" AS "projectId",
                      COUNT(DISTINCT instance."externalId")::text AS "count"
               FROM "OpenStackResource" AS volume
               JOIN "OpenStackResource" AS instance
                 ON instance."projectId" = volume."projectId"
                AND instance."openStackCloudId" = volume."openStackCloudId"
                AND instance."kind" = 'Instance'
                AND instance."externalId" = volume."facts"->>'attachedToInstance'
                AND instance."deletedAt" IS NULL
               WHERE volume."projectId" = $1 AND volume."openStackCloudId" = $2
                 AND volume."kind" = 'Volume'
                 AND volume."deletedAt" IS NULL
                 AND volume."facts"->>'pool' = $3
                 AND volume."regionName" IS NOT DISTINCT FROM $4
               GROUP BY instance."openStackProjectId""#,
        )
        .bind(radius.project_id)
        .bind(radius.cloud_id)
        .bind(&pool_name)
        .bind(region.as_deref())
        .fetch_all(radius.pool)
        .await?
        .iter()
        .map(|row| -> Result<(Option<String>, f64), sqlx::Error> {
            let count: Option<String> = row.try_get("count")?;
            Ok((
                row.try_get("projectId")?,
                parse_int(count.as_deref().unwrap_or("")),
            ))
        })
        .collect::<Result<Vec<_>, _>>()?;
        radius.counts.push((Count::Instance, instances));
        return radius.finish(true, include_every_project).await;
    }
    // No volume names this pool. If any of the cloud's volumes names a pool, this one
    // holds none; if none does, nothing says where they are, so it cannot tell.
    let named: Option<i32> = sqlx::query_scalar(
        r#"SELECT 1 FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Volume' AND "deletedAt" IS NULL
             AND "regionName" IS NOT DISTINCT FROM $3
             AND "facts"->>'pool' IS NOT NULL
           LIMIT 1"#,
    )
    .bind(radius.project_id)
    .bind(radius.cloud_id)
    .bind(region.as_deref())
    .fetch_optional(radius.pool)
    .await?;
    radius.finish(named.is_some(), include_every_project).await
}

async fn api_blast_radius(
    mut radius: Radius<'_>,
    part: &ReachPart,
    include_every_project: bool,
) -> Result<BlastRadius, sqlx::Error> {
    let service = part.name.as_deref().unwrap_or("");
    let kinds: &[(&str, Count)] = match service {
        "compute" | "identity" | "placement" | "image" => &[("Instance", Count::Instance)],
        "volume" => &[("Volume", Count::Volume)],
        "network" => &[("Router", Count::Router), ("FloatingIp", Count::FloatingIp)],
        "orchestration" => &[("Stack", Count::Stack)],
        "container-infra" => &[("ContainerCluster", Count::ContainerCluster)],
        "sharev2" => &[("Share", Count::Share)],
        "load-balancer" => &[("LoadBalancer", Count::LoadBalancer)],
        "database" => &[("DatabaseInstance", Count::DatabaseInstance)],
        "object-store" => &[("ObjectContainer", Count::ObjectContainer)],
        "dns" => &[("DnsZone", Count::DnsZone)],
        _ => &[],
    };
    for (kind, count) in kinds {
        // Keystone is global: without it nobody can do anything anywhere.
        if service == "identity" {
            radius.count(*count, kind, "TRUE", Vec::new()).await?;
        } else {
            let region = part.region_name.clone();
            radius
                .count(
                    *count,
                    kind,
                    r#""regionName" IS NOT DISTINCT FROM $3"#,
                    vec![Bind::Text(region)],
                )
                .await?;
        }
    }
    radius.finish(true, include_every_project).await
}

/// `getBlastRadius`: what a part takes with it, project by project, by what its kind reaches. A
/// part whose reach nothing here can read answers an empty radius that says it cannot tell.
pub async fn blast_radius(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    part: &ReachPart,
    include_every_project: bool,
) -> Result<BlastRadius, sqlx::Error> {
    let mut radius = Radius {
        pool,
        project_id,
        cloud_id,
        region_name: part.region_name.clone(),
        counts: Vec::new(),
    };
    let fact = |name: &str| {
        part.facts
            .as_ref()
            .and_then(|facts| facts.get(name))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let hypervisor_name = part.hypervisor_name.clone().filter(|name| !name.is_empty());
    let external_id = part.external_id.clone().filter(|id| !id.is_empty());

    match part.kind.as_str() {
        "Hypervisor" => {
            hypervisor_blast_radius(
                radius,
                part,
                hypervisor_name.as_deref(),
                include_every_project,
            )
            .await
        }
        "Instance" => {
            let mut belongs_to = read_magnum_clusters_of_servers(
                pool,
                project_id,
                cloud_id,
                part.region_name.as_deref(),
                std::slice::from_ref(&part.name),
            )
            .await?;
            belongs_to.extend(
                read_stacks_owning(
                    pool,
                    project_id,
                    cloud_id,
                    "ownedInstanceIds",
                    external_id.as_deref(),
                )
                .await?,
            );
            let mut result = BlastRadius::empty(false);
            result.belongs_to = Some(belongs_to);
            Ok(result)
        }
        "Volume" => {
            let belongs_to = read_stacks_owning(
                pool,
                project_id,
                cloud_id,
                "ownedVolumeIds",
                external_id.as_deref(),
            )
            .await?;
            let mut result = BlastRadius::empty(false);
            result.belongs_to = Some(belongs_to);
            Ok(result)
        }
        "Service" if part.name.as_deref() == Some("nova-compute") => {
            // A service says compute-01 where its instances say compute-01.example.internal.
            let host = short_host_name(fact("host").as_deref());
            let like = format!(
                "{}.%",
                host.chars().fold(String::new(), |mut escaped, character| {
                    if matches!(character, '\\' | '%' | '_') {
                        escaped.push('\\');
                    }
                    escaped.push(character);
                    escaped
                })
            );
            let hypervisors: Vec<Option<String>> = sqlx::query_scalar(
                r#"SELECT "hypervisorName" FROM "OpenStackResource"
                   WHERE "projectId" = $1 AND "openStackCloudId" = $2
                     AND "kind" = 'Hypervisor' AND "deletedAt" IS NULL
                     AND "regionName" IS NOT DISTINCT FROM $3
                     AND ("hypervisorName" = $4 OR "hypervisorName" LIKE $5)"#,
            )
            .bind(project_id)
            .bind(cloud_id)
            .bind(part.region_name.as_deref())
            .bind(&host)
            .bind(like)
            .fetch_all(pool)
            .await?;
            for hypervisor in hypervisors
                .into_iter()
                .flatten()
                .filter(|name| !name.is_empty())
            {
                radius.instances_on(&hypervisor).await?;
                radius.load_balancers_on(&hypervisor).await?;
            }
            radius.finish(true, include_every_project).await
        }
        "Service" if part.name.as_deref() == Some("neutron-l3-agent") => {
            let Some(agent_id) = fact("agentId") else {
                return Ok(BlastRadius::empty(false));
            };
            l3_agent_blast_radius(radius, &agent_id, include_every_project).await
        }
        "Router" => {
            if let Some(external_id) = external_id {
                radius.floating_ips_through(vec![external_id]).await?;
            }
            radius.finish(true, include_every_project).await
        }
        "BareMetalNode" => {
            if let Some(external_id) = external_id {
                radius.instances_on(&external_id).await?;
            }
            radius.finish(true, include_every_project).await
        }
        "StoragePool" => storage_pool_blast_radius(radius, part, include_every_project).await,
        "Api" => api_blast_radius(radius, part, include_every_project).await,
        "Stack" if external_id.is_some() => {
            let mut result = radius.finish(true, include_every_project).await?;
            if let Some(stack_id) = external_id.as_deref() {
                result.belongs_to =
                    Some(read_clusters_of_stack(pool, project_id, cloud_id, stack_id).await?);
            }
            Ok(result)
        }
        "ContainerCluster" => {
            let mut result = radius.finish(true, include_every_project).await?;
            let belongs_to = match fact("stackId") {
                Some(stack_id) => {
                    read_stacks_by_id(pool, project_id, cloud_id, &[stack_id]).await?
                }
                None => Vec::new(),
            };
            result.belongs_to = Some(belongs_to);
            Ok(result)
        }
        // Nothing else has a reach of its own that this can read.
        _ => Ok(BlastRadius::empty(false)),
    }
}

/// The part a monitor's series is about, as its row says it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FoundPart {
    /// Its kind.
    pub kind: String,
    /// Its row's id.
    pub external_id: String,
    /// What the row calls it.
    pub name: Option<String>,
    /// Its region.
    pub region_name: Option<String>,
    /// The hypervisor it runs on, or this one.
    pub(crate) hypervisor_name: Option<String>,
    /// The machine that a service's worker runs on.
    pub(crate) worker_host: Option<String>,
}

/// What an alert or incident on a part takes with it, and whose it is
/// (`OpenStackAlertContextResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AlertContext {
    /// What the part takes with it.
    pub radius: Option<BlastRadius>,
    /// A project the series itself names, or the part's own.
    pub project_id: Option<String>,
    /// That project's display name, when the inventory holds its project row.
    pub project_name: Option<String>,
    /// That project's domain, when the inventory holds the project and says.
    pub domain_id: Option<String>,
    /// The part, when the series names one with a row.
    pub part: Option<FoundPart>,
    /// Set when the part is a whole region's API.
    pub region_wide: Option<RegionWide>,
    /// Control-plane dependencies currently down that probably caused this failure.
    pub probable_causes: Vec<ProbableCause>,
    /// Busiest instances on a hypervisor load alert.
    pub busiest_instances: Vec<BusyInstance>,
    /// Check findings on an `openstack_check_*` monitor.
    pub check_findings: Option<CheckFindings>,
}

impl AlertContext {
    /// `OpenStackAlertContext.toMarkdown`: safe Markdown lines describing what this alert or
    /// incident takes with it, and whose it is. Empty string when there is nothing to say.
    pub fn to_markdown(&self) -> String {
        alert_context_to_markdown(&AlertContextMarkdown {
            radius: self.radius.as_ref(),
            project_id: self.project_id.as_deref(),
            project_name: self.project_name.as_deref(),
            domain_id: self.domain_id.as_deref(),
            part_kind: self.part.as_ref().map(|p| p.kind.as_str()),
            region_wide: self.region_wide.as_ref(),
            busiest_instances: &self.busiest_instances,
            check_findings: self.check_findings.as_ref(),
            probable_causes: &self.probable_causes,
        })
    }

    /// `OpenStackAlertContext.describeSeries`: `description` with what this says of the alert or
    /// incident, or `None` when it says nothing.
    pub fn added_to(&self, description: &str) -> Option<String> {
        let said = self.to_markdown();
        (!said.is_empty()).then(|| description_with_alert_context(description, &said))
    }

    /// `getOpenStackProjectsReached`: every project an alert or incident reaches - the one its
    /// series names, and each its part holds something of, with its name and what it holds on
    /// the part - past what a description lists.
    pub fn projects_reached(&self) -> Vec<ReachedProject> {
        let mut reached: Vec<ReachedProject> = Vec::new();
        if let Some(project_id) = &self.project_id {
            reached.push(ReachedProject::new(
                project_id.clone(),
                self.domain_id.clone(),
            ));
        }
        let projects = self
            .radius
            .as_ref()
            .map(BlastRadius::every_named_project)
            .unwrap_or_default();
        for project in projects {
            let holdings = describe_holdings(&project.holdings);
            let at = reached
                .iter()
                .position(|known| known.project_id == project.project_id);
            let domain_id = at
                .and_then(|at| reached[at].domain_id.clone())
                .or_else(|| project.domain_id.clone());
            let one = ReachedProject {
                project_id: project.project_id.clone(),
                domain_id,
                name: project.name.clone().filter(|name| !name.is_empty()),
                holdings: Some(holdings).filter(|holdings| !holdings.is_empty()),
            };
            match at {
                Some(at) => reached[at] = one,
                None => reached.push(one),
            }
        }
        reached
    }
}

async fn read_check_findings(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    series_labels: Option<&Map<String, Value>>,
    metric_names: &[String],
) -> Option<CheckFindings> {
    let row = match sqlx::query(
        r#"SELECT "apiCheckResult", "lifecycleRecords"
           FROM "OpenStackCloudCheck"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .fetch_optional(pool)
    .await
    {
        Ok(row) => row,
        Err(error) => {
            tracing::warn!("Could not read what an OpenStack check met: {error}");
            return None;
        }
    };
    let row = row?;
    let api_result: Option<Value> = row.try_get("apiCheckResult").ok().flatten();
    let lifecycle_records: Option<Value> = row.try_get("lifecycleRecords").ok().flatten();
    check_findings(
        series_labels,
        metric_names,
        api_result.as_ref(),
        lifecycle_records.as_ref(),
    )
}

struct ProbableCauseTarget<'a> {
    part_kind: &'a str,
    part_name: Option<&'a str>,
    part_host: Option<&'a str>,
    region_name: Option<&'a str>,
}

async fn read_probable_causes(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    target: &ProbableCauseTarget<'_>,
    now: DateTime<Utc>,
) -> Vec<ProbableCause> {
    let rows = match sqlx::query(
        r#"SELECT "name", "regionName", "status", "facts", "lastSeenAt"
           FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'ControlPlane' AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(CONTROL_PLANE_ROWS_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                "Could not read what an OpenStack part's failure is probably caused by: {error}"
            );
            return Vec::new();
        }
    };
    let control_rows: Vec<ControlPlaneRow> = rows
        .into_iter()
        .map(|row| ControlPlaneRow {
            name: row.try_get("name").ok().flatten(),
            region_name: row.try_get("regionName").ok().flatten(),
            status: row.try_get("status").ok().flatten(),
            facts: row.try_get("facts").ok().flatten(),
            last_seen_at: row.try_get("lastSeenAt").ok().flatten(),
        })
        .collect();
    probable_causes(
        target.part_kind,
        target.part_name,
        target.part_host,
        target.region_name,
        &control_rows,
        now,
    )
}

fn read_ch_f64(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

async fn read_busiest_instances(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    cloud_id: Uuid,
    hypervisor_name: &str,
    now: DateTime<Utc>,
) -> Vec<BusyInstance> {
    let cloud_name: Option<String> = match sqlx::query_scalar(
        r#"SELECT "name" FROM "OpenStackCloud"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cloud_id)
    .fetch_optional(pool)
    .await
    {
        Ok(name) => name.flatten(),
        Err(error) => {
            tracing::warn!("Could not name a hypervisor's busiest instances: {error}");
            return Vec::new();
        }
    };
    let Some(cloud_name) = cloud_name.filter(|name| !name.is_empty()) else {
        return Vec::new();
    };

    let start = now - Duration::minutes(BUSIEST_INSTANCES_WINDOW_MINUTES);
    let metric_names: Vec<String> = [
        INSTANCE_METRIC_CPU_USAGE,
        INSTANCE_METRIC_CPU_UTILIZATION,
        INSTANCE_METRIC_CPU_CONTENTION,
        INSTANCE_METRIC_MEMORY_RESIDENT,
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    let mut statement = Statement::from_sql("SELECT name, attributes[");
    statement.push_text_param(INSTANCE_ID_ATTRIBUTE, ParamOptions::plain());
    statement
        .push_sql("] AS instanceId, avg(value) AS avgValue FROM MetricItemV3 WHERE projectId = ");
    statement.push_text_param(&project_id.to_string(), ParamOptions::plain());
    statement.push_sql(" AND name IN ");
    statement.push_text_in_list(&metric_names, false);
    statement.push_sql(" AND time >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    statement.push_sql(" AND time <= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
    statement.push_sql(" AND retentionDate >= now() AND isNotNull(value) AND attributes[");
    statement.push_text_param("resource.openstack.cloud.name", ParamOptions::plain());
    statement.push_sql("] = ");
    statement.push_text_param(&cloud_name, ParamOptions::plain());
    statement.push_sql(" AND attributes[");
    statement.push_text_param(HYPERVISOR_ATTRIBUTE, ParamOptions::plain());
    statement.push_sql("] = ");
    statement.push_text_param(hypervisor_name, ParamOptions::plain());
    statement.push_sql(" AND attributes[");
    statement.push_text_param(INSTANCE_ID_ATTRIBUTE, ParamOptions::plain());
    statement.push_sql("] != '' GROUP BY name, instanceId LIMIT 4000");

    let rows: Vec<Value> = match clickhouse
        .query_statement_rows(&statement, &QuerySettings::default())
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!("Could not name a hypervisor's busiest instances: {error}");
            return Vec::new();
        }
    };

    let mut cpu_cores: HashMap<String, f64> = HashMap::new();
    let mut cpu_percent: HashMap<String, f64> = HashMap::new();
    let mut contention_percent: HashMap<String, f64> = HashMap::new();
    let mut memory_resident_bytes: HashMap<String, f64> = HashMap::new();

    for row in &rows {
        let Some(metric) = row.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(instance_id) = row
            .get("instanceId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let Some(avg) = read_ch_f64(row.get("avgValue")) else {
            continue;
        };
        let target = match metric {
            INSTANCE_METRIC_CPU_USAGE => &mut cpu_cores,
            INSTANCE_METRIC_CPU_UTILIZATION => &mut cpu_percent,
            INSTANCE_METRIC_CPU_CONTENTION => &mut contention_percent,
            INSTANCE_METRIC_MEMORY_RESIDENT => &mut memory_resident_bytes,
            _ => continue,
        };
        target.insert(instance_id.to_string(), avg);
    }

    let merged = merge_instance_usage(
        &cpu_cores,
        &cpu_percent,
        &contention_percent,
        &memory_resident_bytes,
    );
    let busiest = rank_instances_by_cpu(&merged, BUSIEST_INSTANCES_IN_AN_ALERT);
    if busiest.is_empty() {
        return Vec::new();
    }

    let ids: Vec<String> = busiest.iter().map(|r| r.instance_id.clone()).collect();
    let mut names: HashMap<String, String> = HashMap::new();
    match sqlx::query(
        r#"SELECT "externalId", "name" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Instance' AND "externalId" = ANY($3::text[])
             AND "deletedAt" IS NULL
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(&ids)
    .bind(i64::try_from(ids.len()).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await
    {
        Ok(name_rows) => {
            for row in name_rows {
                if let (Ok(id), Ok(Some(name))) = (
                    row.try_get::<String, _>("externalId"),
                    row.try_get::<Option<String>, _>("name"),
                ) {
                    if !name.is_empty() {
                        names.insert(id, name);
                    }
                }
            }
        }
        Err(error) => {
            tracing::warn!("Could not name a hypervisor's busiest instances: {error}");
            return Vec::new();
        }
    }

    busiest
        .into_iter()
        .map(|reading| {
            let name = names.get(&reading.instance_id).cloned();
            BusyInstance { reading, name }
        })
        .collect()
}

/// `OpenStackAlertContext.read`: finds the part a monitor's series is about, its blast radius,
/// cross-product reach, probable causes, busiest instances (when ClickHouse is provided), check
/// findings, and owning project name + domain.
pub async fn alert_context_full(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    cloud_id: Uuid,
    series_labels: Option<&Map<String, Value>>,
    metric_names: &[String],
    now: DateTime<Utc>,
) -> Result<AlertContext, sqlx::Error> {
    let mut context = AlertContext {
        project_id: project_of_series(series_labels),
        ..AlertContext::default()
    };
    if is_check_monitor(metric_names) {
        context.check_findings =
            read_check_findings(pool, project_id, cloud_id, series_labels, metric_names).await;
        return Ok(context);
    }
    for candidate in part_of_series(series_labels, metric_names) {
        let row = sqlx::query(
            r#"SELECT "name", "regionName", "hypervisorName", "openStackProjectId", "externalId",
                      "facts"
               FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "openStackCloudId" = $2
                 AND "kind" = $3 AND "externalId" = $4 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(cloud_id)
        .bind(candidate.kind)
        .bind(&candidate.external_id)
        .fetch_optional(pool)
        .await?;
        let Some(row) = row else {
            continue;
        };
        let part = ReachPart {
            kind: candidate.kind.to_string(),
            name: row.try_get("name")?,
            region_name: row.try_get("regionName")?,
            hypervisor_name: row.try_get("hypervisorName")?,
            external_id: row.try_get("externalId")?,
            facts: row.try_get("facts")?,
        };
        let owner: Option<String> = row.try_get("openStackProjectId")?;
        context.project_id = context
            .project_id
            .or(owner.filter(|owner| !owner.is_empty()));
        let mut radius = blast_radius(pool, project_id, cloud_id, &part, true).await?;
        context.region_wide = region_wide_of_part(
            Some(&part.kind),
            part.name.as_deref(),
            part.region_name.as_deref(),
        );
        // Beyond the cloud: best effort on its own so a Kubernetes/Host failure keeps cloud reach.
        match get_reach_of_part(
            pool,
            project_id,
            cloud_id,
            &ReachOfPartInput {
                kind: &part.kind,
                name: part.name.as_deref(),
                region_name: part.region_name.as_deref(),
                hypervisor_name: part.hypervisor_name.as_deref(),
                facts: part.facts.as_ref(),
            },
            now,
        )
        .await
        {
            Ok(Some(reach)) => radius.across_products = Some(reach),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(
                    "Could not read what an OpenStack part reaches beyond the cloud: {error}"
                );
            }
        }
        context.radius = Some(radius);
        if matches!(part.kind.as_str(), "Service" | "Api") {
            let service_label = read_label(series_labels, "service");
            let host_label = read_label(series_labels, "hostname");
            context.probable_causes = read_probable_causes(
                pool,
                project_id,
                cloud_id,
                &ProbableCauseTarget {
                    part_kind: &part.kind,
                    part_name: service_label.as_deref(),
                    part_host: host_label.as_deref(),
                    region_name: part.region_name.as_deref(),
                },
                now,
            )
            .await;
        }
        if part.kind == "Hypervisor" && is_hypervisor_usage_monitor(metric_names) {
            if let (Some(hv), Some(ch)) = (
                part.hypervisor_name.as_deref().filter(|s| !s.is_empty()),
                clickhouse,
            ) {
                context.busiest_instances =
                    read_busiest_instances(pool, ch, project_id, cloud_id, hv, now).await;
            }
        }
        let worker_host = part.facts.as_ref().and_then(|facts| facts.get("host"));
        let worker_host = worker_host.and_then(Value::as_str);
        let worker_host = worker_host.filter(|host| !host.is_empty());
        let worker_host = worker_host.map(ToString::to_string);
        context.part = Some(FoundPart {
            kind: part.kind,
            external_id: candidate.external_id,
            name: part.name.filter(|name| !name.is_empty()),
            region_name: part.region_name.filter(|region| !region.is_empty()),
            hypervisor_name: part.hypervisor_name.filter(|name| !name.is_empty()),
            worker_host,
        });
        break;
    }
    if let Some(open_stack_project) = context.project_id.as_deref() {
        let (name, domain) =
            project_identity(pool, project_id, cloud_id, open_stack_project).await?;
        context.project_name = name;
        context.domain_id = domain;
    }
    Ok(context)
}

/// `OpenStackAlertContext.read` without ClickHouse (e.g. for callers that only read PG rows).
#[cfg(any(test, feature = "testkit"))]
pub async fn alert_context(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    series_labels: Option<&Map<String, Value>>,
    metric_names: &[String],
) -> Result<AlertContext, sqlx::Error> {
    alert_context_full(
        pool,
        None,
        project_id,
        cloud_id,
        series_labels,
        metric_names,
        Utc::now(),
    )
    .await
}

/// The name and domain a project of the cloud has in inventory (`name`, `facts.domainId`).
async fn project_identity(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    open_stack_project: &str,
) -> Result<(Option<String>, Option<String>), sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "name", "facts" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Project' AND "externalId" = $3 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(open_stack_project)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok((None, None));
    };
    let name: Option<String> = row
        .try_get::<Option<String>, _>("name")?
        .filter(|n| !n.is_empty());
    let facts: Option<Value> = row.try_get("facts")?;
    let domain = facts
        .as_ref()
        .and_then(|f| f.get("domainId"))
        .and_then(Value::as_str)
        .filter(|d| !d.is_empty())
        .map(str::to_string);
    Ok((name, domain))
}

/// `OpenStackMaintenanceParts.readHostsOfZone`: the hosts the inventory has in a zone now.
pub async fn hosts_of_zone(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    zone_name: &str,
    region_name: Option<&str>,
) -> Result<Vec<String>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "hypervisorName", "name" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Hypervisor' AND "availabilityZone" = $3 AND "deletedAt" IS NULL
             AND ($4::text IS NULL OR "regionName" = $4)
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(zone_name)
    .bind(region_name.filter(|region| !region.is_empty()))
    .bind(ROWS_PER_PROJECT)
    .fetch_all(pool)
    .await?;
    let mut hosts = Vec::new();
    for row in rows {
        let hypervisor: Option<String> = row.try_get("hypervisorName")?;
        let name: Option<String> = row.try_get("name")?;
        if let Some(host) = hypervisor
            .filter(|host| !host.is_empty())
            .or(name.filter(|name| !name.is_empty()))
        {
            hosts.push(host);
        }
    }
    Ok(hosts)
}

/// The hosts a part of a cloud comes to: itself, or those that the inventory has in the zone now.
async fn hosts_of_part(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    part: &MaintenancePart,
) -> Result<Vec<String>, sqlx::Error> {
    match part.kind {
        MaintenancePartKind::AvailabilityZone => {
            let region = part.region_name.as_deref();
            hosts_of_zone(pool, project_id, cloud_id, &part.name, region).await
        }
        MaintenancePartKind::Hypervisor => Ok(vec![part.name.clone()]),
    }
}

/// `OpenStackMaintenanceParts.readEventsCoveringHost`: the maintenance events in progress that a
/// host is under, each with its title: on the host, on the zone it is in, or on the whole of its
/// cloud. What the cloud's monitors are quiet by, seen from the host.
pub(crate) async fn events_covering_host(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    host_name: &str,
    region_name: Option<&str>,
) -> Result<Vec<(Uuid, String)>, DbError> {
    let db = |error: sqlx::Error| DbError::Database(error.to_string());
    let in_progress = in_progress_maintenance_state_ids(pool, project_id).await?;
    let events: Vec<(Uuid, Option<String>, Option<Value>, bool)> = sqlx::query_as(
        r#"SELECT m."_id", m."title", m."openStackParts",
                  EXISTS (SELECT 1 FROM "ScheduledMaintenanceOpenStackCloud" j
                          WHERE j."scheduledMaintenanceId" = m."_id" AND j."openStackCloudId" = $3)
           FROM "ScheduledMaintenance" m
           WHERE m."projectId" = $1 AND m."currentScheduledMaintenanceStateId" = ANY($2)
             AND m."deletedAt" IS NULL
           ORDER BY m."startsAt", m."_id"
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(&in_progress)
    .bind(cloud_id)
    .bind(ROWS_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(db)?;

    let (cloud, machine) = (cloud_id.to_string(), machine_of_host(host_name));
    let mut covering = Vec::new();
    for (id, title, parts, is_on_the_cloud) in events {
        let mut parts = read_maintenance_parts(parts.as_ref());
        parts.retain(|part| part.open_stack_cloud_id == cloud);
        // An event that names no part of the cloud is on the whole of it.
        let mut is_covered = parts.is_empty() && is_on_the_cloud;
        // A host's name repeats between regions.
        parts.retain(|part| part.region_name.as_deref() == region_name);
        for part in &parts {
            let hosts = hosts_of_part(pool, project_id, cloud_id, part)
                .await
                .map_err(db)?;
            is_covered |= hosts.iter().any(|host| machine_of_host(host) == machine);
        }
        if is_covered {
            covering.push((id, title.unwrap_or_default()));
        }
    }
    Ok(covering)
}

/// `OpenStackMaintenanceReach.read`: one answer for all of a cloud's parts, a project on two of
/// them one project. A zone comes to the hosts the inventory has in it now.
pub async fn maintenance_reach(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    parts: &[MaintenancePart],
) -> Result<BlastRadius, sqlx::Error> {
    let mut radii = Vec::new();
    for part in parts {
        for host in hosts_of_part(pool, project_id, cloud_id, part).await? {
            let part = ReachPart {
                kind: "Hypervisor".to_string(),
                name: Some(host.clone()),
                hypervisor_name: Some(host),
                region_name: part.region_name.clone(),
                ..ReachPart::default()
            };
            radii.push(blast_radius(pool, project_id, cloud_id, &part, true).await?);
        }
    }
    Ok(if radii.is_empty() {
        BlastRadius::empty(true)
    } else {
        merge_blast_radii(&radii)
    })
}
