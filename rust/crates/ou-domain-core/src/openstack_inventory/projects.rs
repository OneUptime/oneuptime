//! What each project and each domain of a cloud holds.

use super::attention::{attention, Attention, Question};
use super::{from_row, Cloud};
use chrono::{DateTime, Utc};
use ou_telemetry::inventory::openstack::kind;
use serde::Serialize;

/// The most projects one read answers for (`OPENSTACK_PROJECTS_PER_READ`).
const PROJECTS_PER_READ: usize = 200;
/// The most rows of a kind that need someone on a page of projects.
const ATTENTION_OF_PROJECTS: i64 = 500;
/// The most of them on one project's page (`OPENSTACK_PROJECT_ATTENTION_ROWS_PER_KIND`).
const ATTENTION_OF_ONE_PROJECT: i64 = 200;
/// The most hosts that are down a project's page names (`OPENSTACK_PROJECT_HOSTS_DOWN_LIMIT`).
const HOSTS_DOWN: i64 = 100;
/// The most labels it names (`OPENSTACK_PROJECT_LABEL_LIMIT`).
const LABELS: i64 = 50;
/// The most projects of a domain a list is narrowed to (`OPENSTACK_DOMAIN_PROJECT_ID_LIMIT`).
const PROJECTS_OF_A_DOMAIN: usize = 5_000;

/// What one project runs (`OpenStackProjectSummary`).
#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectSummary {
    project_id: String,
    instance_count: i64,
    active_instance_count: i64,
    volume_count: i64,
    network_count: i64,
    router_count: i64,
    floating_ip_count: i64,
    stack_count: i64,
    container_cluster_count: i64,
    share_count: i64,
    load_balancer_count: i64,
    database_instance_count: i64,
    object_container_count: i64,
    dns_zone_count: i64,
}

impl ProjectSummary {
    /// Where the number of a kind stands, for the kinds a project is counted by.
    fn count_of(&mut self, part_kind: &str) -> Option<&mut i64> {
        match part_kind {
            kind::INSTANCE => Some(&mut self.instance_count),
            kind::VOLUME => Some(&mut self.volume_count),
            kind::NETWORK => Some(&mut self.network_count),
            kind::ROUTER => Some(&mut self.router_count),
            kind::FLOATING_IP => Some(&mut self.floating_ip_count),
            kind::STACK => Some(&mut self.stack_count),
            kind::CONTAINER_CLUSTER => Some(&mut self.container_cluster_count),
            kind::SHARE => Some(&mut self.share_count),
            kind::LOAD_BALANCER => Some(&mut self.load_balancer_count),
            kind::DATABASE_INSTANCE => Some(&mut self.database_instance_count),
            kind::OBJECT_CONTAINER => Some(&mut self.object_container_count),
            kind::DNS_ZONE => Some(&mut self.dns_zone_count),
            _ => None,
        }
    }
}

/// What each of a page of projects runs, and what of it may need someone.
#[derive(Debug, Default, Serialize)]
pub(crate) struct ProjectsPage {
    summaries: Vec<ProjectSummary>,
    attention: Attention,
}

/// `project-summaries`: a page of the Projects list, in reads over these projects alone.
pub(crate) async fn page_of_projects(
    cloud: Cloud<'_>,
    project_ids: &[&str],
    now: DateTime<Utc>,
) -> Result<ProjectsPage, sqlx::Error> {
    let project_ids = &project_ids[..project_ids.len().min(PROJECTS_PER_READ)];
    if project_ids.is_empty() {
        return Ok(ProjectsPage::default());
    }
    Ok(ProjectsPage {
        summaries: project_summaries(cloud, project_ids).await?,
        attention: attention(
            cloud,
            Question {
                region_name: None,
                project_ids: Some(project_ids),
                rows_per_kind: ATTENTION_OF_PROJECTS,
            },
            now,
        )
        .await?,
    })
}

/// `getProjectSummaries`: what each of these projects runs, in one read grouped by project and
/// kind. One that runs nothing is there with zeros.
async fn project_summaries(
    cloud: Cloud<'_>,
    project_ids: &[&str],
) -> Result<Vec<ProjectSummary>, sqlx::Error> {
    const COUNTED: [&str; 12] = [
        kind::INSTANCE,
        kind::VOLUME,
        kind::NETWORK,
        kind::ROUTER,
        kind::FLOATING_IP,
        kind::STACK,
        kind::CONTAINER_CLUSTER,
        kind::SHARE,
        kind::LOAD_BALANCER,
        kind::DATABASE_INSTANCE,
        kind::OBJECT_CONTAINER,
        kind::DNS_ZONE,
    ];
    let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
        r#"SELECT "openStackProjectId", "kind", COUNT(*),
                  COUNT(*) FILTER (WHERE "status" = 'ACTIVE')
           FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "deletedAt" IS NULL
             AND "kind" = ANY($3) AND "openStackProjectId" = ANY($4)
           GROUP BY 1, 2"#,
    )
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(&COUNTED[..])
    .bind(project_ids)
    .fetch_all(cloud.pool)
    .await?;
    let mut summaries: Vec<ProjectSummary> = Vec::with_capacity(project_ids.len());
    for id in project_ids {
        if !summaries.iter().any(|summary| summary.project_id == *id) {
            summaries.push(ProjectSummary {
                project_id: (*id).to_string(),
                ..ProjectSummary::default()
            });
        }
    }
    for (project_id, part_kind, count, active) in rows {
        let Some(summary) = summaries
            .iter_mut()
            .find(|summary| summary.project_id == project_id)
        else {
            continue;
        };
        if part_kind == kind::INSTANCE {
            summary.active_instance_count = active;
        }
        if let Some(place) = summary.count_of(&part_kind) {
            *place = count;
        }
    }
    Ok(summaries)
}

/// A host that is down with instances of the project on it (`OpenStackProjectHostDown`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HostDown {
    hypervisor_name: String,
    region_name: Option<String>,
    external_id: String,
    instance_count: i64,
}
from_row!(HostDown {
    hypervisor_name: "hypervisorName",
    region_name: "regionName",
    external_id: "externalId",
    instance_count: "instanceCount",
});

/// A label the project's instances carry (`OpenStackProjectLabel`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Label {
    key: String,
    value: Option<String>,
    instance_count: i64,
}
from_row!(Label {
    key: "key",
    value: "value",
    instance_count: "instanceCount",
});

/// One project's page (`OpenStackProjectOverview`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectOverview {
    summary: ProjectSummary,
    attention: Attention,
    hosts_down: Vec<HostDown>,
    labels: Vec<Label>,
}

/// `getProjectOverview`: what a project runs, what of it may need someone, the hosts that are down
/// with its instances on them, which is the failure nobody in the project caused and everybody in
/// it feels, and the labels its instances carry.
pub(crate) async fn project_overview(
    cloud: Cloud<'_>,
    project_id: &str,
    now: DateTime<Utc>,
) -> Result<ProjectOverview, sqlx::Error> {
    let project_ids = [project_id];
    let question = Question {
        region_name: None,
        project_ids: Some(&project_ids),
        rows_per_kind: ATTENTION_OF_ONE_PROJECT,
    };
    let hosts_down = sqlx::query_as(
        r#"SELECT host."hypervisorName", host."regionName", host."externalId",
                  COUNT(*) AS "instanceCount"
           FROM "OpenStackResource" AS instance
           JOIN "OpenStackResource" AS host
             ON host."projectId" = instance."projectId"
            AND host."openStackCloudId" = instance."openStackCloudId"
            AND host."kind" = 'Hypervisor'
            AND host."hypervisorName" = instance."hypervisorName"
            AND host."regionName" IS NOT DISTINCT FROM instance."regionName"
            AND host."deletedAt" IS NULL
           WHERE instance."projectId" = $1 AND instance."openStackCloudId" = $2
             AND instance."kind" = 'Instance' AND instance."openStackProjectId" = $3
             AND instance."deletedAt" IS NULL
             AND host."status" = 'down'
             AND COALESCE(host."adminState", '') NOT IN ('disabled', 'down')
           GROUP BY 1, 2, 3 ORDER BY 4 DESC, 1 ASC, 3 ASC LIMIT $4"#,
    )
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(project_id)
    .bind(HOSTS_DOWN)
    .fetch_all(cloud.pool)
    .await?;
    let labels = sqlx::query_as(
        r#"SELECT label.key AS "key", label.value AS "value", COUNT(*) AS "instanceCount"
           FROM "OpenStackResource",
                jsonb_each_text(CASE WHEN jsonb_typeof("facts"->'labels') = 'object'
                  THEN "facts"->'labels' ELSE '{}'::jsonb END) AS label
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = 'Instance'
             AND "openStackProjectId" = $3 AND "deletedAt" IS NULL
           GROUP BY 1, 2 ORDER BY 3 DESC, 1 ASC, 2 ASC LIMIT $4"#,
    )
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(project_id)
    .bind(LABELS)
    .fetch_all(cloud.pool)
    .await?;
    let summary = project_summaries(cloud, &project_ids)
        .await?
        .pop()
        .unwrap_or_default();
    Ok(ProjectOverview {
        summary,
        attention: attention(cloud, question, now).await?,
        hosts_down,
        labels,
    })
}

/// How many projects a domain holds (`OpenStackDomainSummary`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DomainSummary {
    domain_id: String,
    project_count: i64,
    enabled_project_count: i64,
}
from_row!(DomainSummary {
    domain_id: "domainId",
    project_count: "projectCount",
    enabled_project_count: "enabledProjectCount",
});

/// `getDomainSummaries`: how many projects each domain holds, of those that name theirs.
pub(crate) async fn domain_summaries(cloud: Cloud<'_>) -> Result<Vec<DomainSummary>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "facts"->>'domainId' AS "domainId", COUNT(*) AS "projectCount",
                  COUNT(*) FILTER (WHERE "status" = 'enabled') AS "enabledProjectCount"
           FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "deletedAt" IS NULL
             AND "kind" = 'Project' AND "facts"->>'domainId' IS NOT NULL
           GROUP BY 1 ORDER BY 1"#,
    )
    .bind(cloud.project_id)
    .bind(cloud.id)
    .fetch_all(cloud.pool)
    .await
}

/// The projects of a domain, by ID.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DomainProjects {
    project_ids: Vec<String>,
    /// Whether there are more than a list can be narrowed to.
    is_partial: bool,
}

/// `getProjectIdsOfDomain`: what a filter by domain narrows a list to, since a row knows only its
/// project.
pub(crate) async fn domain_projects(
    cloud: Cloud<'_>,
    domain_id: &str,
) -> Result<DomainProjects, sqlx::Error> {
    let mut project_ids: Vec<String> = sqlx::query_scalar(
        r#"SELECT "externalId" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "deletedAt" IS NULL
             AND "kind" = 'Project' AND "facts"->>'domainId' = $3
           ORDER BY "externalId" ASC LIMIT $4"#,
    )
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(domain_id)
    .bind(i64::try_from(PROJECTS_OF_A_DOMAIN + 1).unwrap_or(i64::MAX))
    .fetch_all(cloud.pool)
    .await?;
    let is_partial = project_ids.len() > PROJECTS_OF_A_DOMAIN;
    project_ids.truncate(PROJECTS_OF_A_DOMAIN);
    Ok(DomainProjects {
        project_ids,
        is_partial,
    })
}
