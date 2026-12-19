//! WHAT A PART OF AN OPENSTACK CLOUD TAKES WITH IT, READ: Node's
//! `OpenStackResourceService.getBlastRadius` (its counts, project by project), the part of
//! `OpenStackAlertContext.read` that finds the part a monitor's series is about, and
//! `OpenStackMaintenanceReach.read`, what the hosts and zones a maintenance event is on hold.
//!
//! The answer is [`ou_openstack::blast_radius`]'s, so the notices and whatever else reads it count
//! alike. What a radius names beyond its counts (the stacks and clusters a part belongs to, the
//! amphorae and load balancers on a host, what it reaches beyond the cloud) is for an incident's
//! description, which is #15543's.

/// What the rules on the projects and domains a record reaches add to it, for the crates that
/// open records on a cloud's parts.
pub use ou_model_hooks::openstack_scoped_rules;
use ou_model_hooks::openstack_scoped_rules::ReachedProject;
use ou_openstack::alert_context::{is_check_monitor, part_of_series, project_of_series};
use ou_openstack::blast_radius::{
    build_blast_radius, describe_holdings, merge_blast_radii, BlastRadius, Count, CountByProject,
};
use ou_openstack::health_rules::short_host_name;
use ou_openstack::js::parse_int;
use ou_openstack::maintenance_part::{MaintenancePart, MaintenancePartKind};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

/// How many rows one read of a project's things holds (`LIMIT_PER_PROJECT`).
const ROWS_PER_PROJECT: i64 = 10_000;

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
            if let Some(hypervisor_name) = hypervisor_name {
                radius.instances_on(&hypervisor_name).await?;
                radius.load_balancers_on(&hypervisor_name).await?;
            }
            radius.finish(true, include_every_project).await
        }
        "Instance" | "Volume" => Ok(BlastRadius::empty(false)),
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
            let routers = sqlx::query(
                r#"SELECT "externalId", "openStackProjectId", "facts" FROM "OpenStackResource"
                   WHERE "projectId" = $1 AND "openStackCloudId" = $2
                     AND "kind" = 'Router' AND "deletedAt" IS NULL
                     AND "facts"->'l3Agents' ? $3"#,
            )
            .bind(project_id)
            .bind(cloud_id)
            .bind(&agent_id)
            .fetch_all(pool)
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
                            *id != agent_id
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
        "StoragePool" => {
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
                .bind(project_id)
                .bind(cloud_id)
                .bind(&pool_name)
                .bind(region.as_deref())
                .fetch_all(pool)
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
            .bind(project_id)
            .bind(cloud_id)
            .bind(region.as_deref())
            .fetch_optional(pool)
            .await?;
            radius.finish(named.is_some(), include_every_project).await
        }
        "Api" => {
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
        "Stack" if external_id.is_some() => radius.finish(true, include_every_project).await,
        "ContainerCluster" => radius.finish(true, include_every_project).await,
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
}

/// What an alert or incident on a part takes with it, and whose it is (the part of Node's
/// `OpenStackAlertContextResult` the notices read).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AlertContext {
    /// What the part takes with it.
    pub radius: Option<BlastRadius>,
    /// A project the series itself names, or the part's own.
    pub project_id: Option<String>,
    /// That project's domain, when the inventory holds the project and says.
    pub domain_id: Option<String>,
    /// The part, when the series names one with a row.
    pub part: Option<FoundPart>,
}

impl AlertContext {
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

/// `OpenStackAlertContext.read`, up to the radius: the part a series is about (the first of its
/// candidates with a row), its project, and what it takes with it, every project of it. A check's
/// series name a region and no part of it.
pub async fn alert_context(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    series_labels: Option<&Map<String, Value>>,
    metric_names: &[String],
) -> Result<AlertContext, sqlx::Error> {
    let mut context = AlertContext {
        project_id: project_of_series(series_labels),
        ..AlertContext::default()
    };
    if is_check_monitor(metric_names) {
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
        context.radius = Some(blast_radius(pool, project_id, cloud_id, &part, true).await?);
        context.part = Some(FoundPart {
            kind: part.kind,
            external_id: candidate.external_id,
            name: part.name.filter(|name| !name.is_empty()),
            region_name: part.region_name.filter(|region| !region.is_empty()),
        });
        break;
    }
    if let Some(open_stack_project) = context.project_id.as_deref() {
        context.domain_id =
            domain_of_project(pool, project_id, cloud_id, open_stack_project).await?;
    }
    Ok(context)
}

/// The domain a project of the cloud is in, as the inventory's row of it says (`facts.domainId`).
async fn domain_of_project(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    open_stack_project: &str,
) -> Result<Option<String>, sqlx::Error> {
    let facts: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "facts" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Project' AND "externalId" = $3 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(open_stack_project)
    .fetch_optional(pool)
    .await?;
    Ok(facts
        .flatten()
        .as_ref()
        .and_then(|facts| facts.get("domainId"))
        .and_then(Value::as_str)
        .map(str::to_string))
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
        let hosts = match part.kind {
            MaintenancePartKind::AvailabilityZone => {
                hosts_of_zone(
                    pool,
                    project_id,
                    cloud_id,
                    &part.name,
                    part.region_name.as_deref(),
                )
                .await?
            }
            MaintenancePartKind::Hypervisor => vec![part.name.clone()],
        };
        for host in hosts {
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
