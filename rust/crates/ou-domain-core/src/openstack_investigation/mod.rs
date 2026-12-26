//! WHAT AN INVESTIGATION IS TOLD OF OPENSTACK, for an incident or an alert that is linked to a
//! cloud, or to a host, a Kubernetes cluster or a service that runs on one (Node's
//! `LinkedInfrastructureContext`): what the part it is about takes with it, what reads as down,
//! failed or full there, how that part's logs are found, and where what it is linked to runs.
//!
//! Each of them that cannot be read is logged and left out. What the record is not linked to
//! itself is told only when everyone who may see the record may see it too.

mod needs;
#[cfg(test)]
mod tests;
mod words;

use crate::openstack_across_products::{read_active_cloud_ids, read_kubernetes_nodes_of_cluster};
use crate::openstack_inventory::attention::{attention, Question, ROWS_PER_KIND};
use crate::openstack_inventory::Cloud;
use crate::openstack_links::{
    placement_of_host, placement_of_kubernetes_node, placements_of_service,
    telemetry_name_of_service, Placement,
};
use crate::openstack_reach::{alert_context_full, AlertContext};
use chrono::{DateTime, Utc};
use needs::Needs;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::metadata::find_table;
use ou_db_pg::read_audience_reader::read_readable_ids;
use ou_db_pg::{DbError, PgService, ReadAudience};
use ou_openstack::alert_context::metric_names_of_monitor;
use ou_openstack::links::ReachAcrossProducts;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// The most clouds whose needs are read (`MAX_OPENSTACK_CLOUDS_READ_FOR_ATTENTION`).
const MAX_CLOUDS: usize = 3;
/// The most places named (`MAX_OPENSTACK_PLACEMENTS`).
const MAX_PLACEMENTS: usize = 10;

const CLOUD: &str = "OpenStackCloud";
const HOST: &str = "Host";
const KUBERNETES_CLUSTER: &str = "KubernetesCluster";
const SERVICE: &str = "Service";

/// Makes a text that somebody else wrote fit to be put before a model, held to that many
/// characters.
pub type Clean = fn(&str, usize) -> String;

/// What it is read with.
#[derive(Debug, Clone, Copy)]
pub struct Reads<'a> {
    /// Reads records for whoever may see the investigated one.
    pub service: &'a PgService,
    /// The database.
    pub pool: &'a PgPool,
    /// The metrics of a hypervisor's instances; none on a server without telemetry.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// Cleans the names, which are whatever somebody called the thing.
    pub clean: Clean,
}

/// An incident or an alert that is investigated.
#[derive(Debug, Clone, Copy)]
pub struct InvestigatedRecord<'a> {
    /// Its project.
    pub project_id: Uuid,
    /// Everyone who may see it.
    pub audience: &'a ReadAudience,
    /// The resources it is linked to, in its order.
    pub resources: &'a [LinkedResource<'a>],
    /// Which series of its monitors it is about.
    pub series_labels: Option<&'a Map<String, Value>>,
    /// The steps of its monitors: a series of a whole region does not say which API it is of.
    pub monitor_steps: &'a [Value],
}

/// A resource the record is linked to.
#[derive(Debug, Clone, Copy)]
pub struct LinkedResource<'a> {
    /// Its model: `Host`.
    pub model: &'a str,
    /// Its id.
    pub id: Uuid,
    /// Its name.
    pub name: &'a str,
    /// What the investigation calls it: `Host "web-1"`.
    pub described: &'a str,
}

/// What the investigation is told.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Told {
    /// Whole lines for its section about linked infrastructure; empty for a record that has
    /// nothing to do with OpenStack.
    pub text: String,
    /// The part the record is about, by the id that the cloud's own changes name it with.
    pub part_id: Option<String>,
}

/// Where something the record is linked to runs.
#[derive(Debug)]
struct Place<'a> {
    resource: LinkedResource<'a>,
    /// What it runs there on, for a service or a cluster.
    through: Option<Through>,
    placement: Placement,
}

/// The machine of a service or of a cluster.
#[derive(Debug)]
struct Through {
    /// `host`, `Kubernetes node` or, of a cluster, `node`.
    noun: &'static str,
    name: String,
    /// The host's or the cluster's record, when OneUptime has one.
    record: Option<(&'static str, Uuid)>,
}

/// Reads what the investigation of `record` is told.
pub async fn read(reads: Reads<'_>, record: InvestigatedRecord<'_>, now: DateTime<Utc>) -> Told {
    let of_openstack = [CLOUD, HOST, KUBERNETES_CLUSTER, SERVICE];
    let mut linked = record.resources.iter();
    if !linked.any(|resource| of_openstack.contains(&resource.model)) {
        return Told::default();
    }
    let clouds: Vec<LinkedResource<'_>> = record
        .resources
        .iter()
        .filter(|resource| resource.model == CLOUD)
        .copied()
        .collect();
    let mut told = Told::default();
    let mut part_logs = None;
    if let Some(cloud) = clouds.first() {
        if let Some(about) = what_it_is_about(reads, record, cloud.id, now).await {
            told.text.push_str(&words::about(&about, reads.clean));
            let part = about.part.as_ref();
            part_logs = part.and_then(needs::log_attributes);
            told.part_id = part.map(|part| part.external_id.clone());
        }
    }
    for cloud in clouds.iter().take(MAX_CLOUDS) {
        if let Some(needs) = needs_of(reads.pool, record.project_id, cloud.id, now).await {
            told.text
                .push_str(&words::needs(cloud.described, &needs, reads.clean));
        }
    }
    if let Some(cloud) = clouds.first() {
        told.text
            .push_str(&words::logs(cloud.name, part_logs, reads.clean));
    }
    let places = places(reads, record, now).await.unwrap_or_else(|error| {
        tracing::warn!("Could not read where the resources of an investigation run: {error}");
        Vec::new()
    });
    told.text.push_str(&words::places(&places, reads.clean));
    told
}

/// What the record's series is about on its cloud, and what that takes with it (`readOpenStack`).
/// None for a record of no series.
async fn what_it_is_about(
    reads: Reads<'_>,
    record: InvestigatedRecord<'_>,
    cloud_id: Uuid,
    now: DateTime<Utc>,
) -> Option<AlertContext> {
    let labels = record.series_labels?;
    let metric_names: Vec<String> = record
        .monitor_steps
        .iter()
        .flat_map(|steps| metric_names_of_monitor(Some(steps)))
        .collect();
    let read = alert_context_full(
        reads.pool,
        reads.clickhouse,
        record.project_id,
        cloud_id,
        Some(labels),
        &metric_names,
        now,
    );
    let mut about = read
        .await
        .inspect_err(|error| {
            tracing::warn!("Could not read what an investigated OpenStack part affects: {error}");
        })
        .ok()?;
    if let Some(radius) = about.radius.as_mut() {
        if let Some(reach) = radius.across_products.take() {
            radius.across_products = keep_readable(reads.service, record.audience, reach)
                .await
                .inspect_err(|error| {
                    tracing::warn!(
                        "Could not read who may see what an OpenStack part reaches: {error}"
                    );
                })
                .ok();
        }
    }
    Some(about)
}

/// `reach` without the hosts, clusters and services that one of the record's readers may not see:
/// they are neither named nor counted.
async fn keep_readable(
    service: &PgService,
    audience: &ReadAudience,
    mut reach: ReachAcrossProducts,
) -> Result<ReachAcrossProducts, DbError> {
    let hosts = reach.hosts.iter().map(|host| host.id.clone()).collect();
    if let Some(readable) = narrowed(service, audience, HOST, hosts).await? {
        reach
            .hosts
            .retain(|host| readable.contains(&host.id.to_lowercase()));
        reach.host_count = reach.hosts.len();
    }
    let clusters = reach.kubernetes_clusters.iter();
    let clusters = clusters.map(|cluster| cluster.id.clone()).collect();
    if let Some(readable) = narrowed(service, audience, KUBERNETES_CLUSTER, clusters).await? {
        let may_see = |id: &str| readable.contains(&id.to_lowercase());
        reach.kubernetes_clusters.retain(|one| may_see(&one.id));
        reach
            .kubernetes_nodes
            .retain(|one| may_see(&one.cluster_id));
        let nodes = reach.kubernetes_clusters.iter().map(|one| one.node_count);
        reach.kubernetes_node_count = nodes.sum();
    }
    let services = reach.services.iter().map(|one| one.id.clone()).collect();
    if let Some(readable) = narrowed(service, audience, SERVICE, services).await? {
        reach
            .services
            .retain(|one| readable.contains(&one.id.to_lowercase()));
        reach.service_count = reach.services.len();
    }
    Ok(reach)
}

/// Which of the records `ids` of a kind everyone in `audience` may see; none when they may see
/// every record of the kind.
async fn narrowed(
    service: &PgService,
    audience: &ReadAudience,
    model: &str,
    ids: Vec<String>,
) -> Result<Option<HashSet<String>>, DbError> {
    let table = find_table(model)
        .ok_or_else(|| DbError::Database(format!("No table is named {model}.")))?;
    if audience.conditions(table).is_empty() {
        return Ok(None);
    }
    read_readable_ids(service, model, &ids, audience)
        .await
        .map(Some)
}

/// What the cloud's page says needs someone (`readOpenStackAttention`).
async fn needs_of(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    now: DateTime<Utc>,
) -> Option<Needs> {
    let cloud = Cloud {
        pool,
        project_id,
        id: cloud_id,
    };
    let question = Question {
        region_name: None,
        project_ids: None,
        rows_per_kind: ROWS_PER_KIND,
    };
    attention(cloud, question, now)
        .await
        .inspect_err(|error| {
            tracing::warn!(
                "Could not read what needs attention on an investigated OpenStack cloud: {error}"
            );
        })
        .ok()
        .map(|read| Needs::of(&read, now))
}

/// Where the hosts, the services and the Kubernetes clusters the record is linked to run
/// (`readOpenStackPlacements`), as far as everyone who may see it may see the cloud and the
/// machine too.
async fn places<'a>(
    reads: Reads<'_>,
    record: InvestigatedRecord<'a>,
    now: DateTime<Utc>,
) -> Result<Vec<Place<'a>>, DbError> {
    let clouds = read_active_cloud_ids(reads.pool, record.project_id).await;
    let clouds = clouds.map_err(|error| DbError::Database(error.to_string()))?;
    let mut places = Vec::new();
    if clouds.is_empty() {
        return Ok(places);
    }
    for resource in record.resources {
        match places_of(reads.pool, record.project_id, *resource, now).await {
            Ok(found) => places.extend(found),
            Err(error) => {
                tracing::warn!(resource_id = %resource.id, "Could not read where a resource of an investigation runs: {error}");
            }
        }
        if places.len() >= MAX_PLACEMENTS {
            break;
        }
    }
    let clouds = places
        .iter()
        .map(|place| place.placement.open_stack_cloud_id.to_string())
        .collect();
    keep_places(reads.service, record.audience, &mut places, CLOUD, clouds).await?;
    for model in [HOST, KUBERNETES_CLUSTER] {
        let machines = places.iter().filter_map(|place| place.through.as_ref());
        let machines = machines.filter_map(|through| through.record);
        let ids = machines
            .filter(|(of, _)| *of == model)
            .map(|(_, id)| id.to_string())
            .collect();
        keep_places(reads.service, record.audience, &mut places, model, ids).await?;
    }
    places.truncate(MAX_PLACEMENTS);
    Ok(places)
}

/// Leaves out the places on a record of `model`, among `ids`, that one of the readers may not
/// see.
async fn keep_places(
    service: &PgService,
    audience: &ReadAudience,
    places: &mut Vec<Place<'_>>,
    model: &str,
    ids: Vec<String>,
) -> Result<(), DbError> {
    if ids.is_empty() {
        return Ok(());
    }
    let Some(readable) = narrowed(service, audience, model, ids).await? else {
        return Ok(());
    };
    places.retain(|place| {
        let on = if model == CLOUD {
            Some(place.placement.open_stack_cloud_id)
        } else {
            let machine = place.through.as_ref().and_then(|through| through.record);
            machine.filter(|(of, _)| *of == model).map(|(_, id)| id)
        };
        on.is_none_or(|id| readable.contains(&id.to_string()))
    });
    Ok(())
}

/// Where one of them runs, whoever may see it.
async fn places_of<'a>(
    pool: &PgPool,
    project_id: Uuid,
    resource: LinkedResource<'a>,
    now: DateTime<Utc>,
) -> Result<Vec<Place<'a>>, sqlx::Error> {
    let mut places = Vec::new();
    let place = |through: Option<Through>, placement: Placement| Place {
        resource,
        through,
        placement,
    };
    match resource.model {
        HOST => {
            if let Some(placement) = placement_of_host(pool, project_id, resource.id).await? {
                places.push(place(None, placement));
            }
        }
        SERVICE => {
            let name = telemetry_name_of_service(pool, project_id, resource.id).await?;
            let Some(name) = name else {
                return Ok(places);
            };
            for found in placements_of_service(pool, project_id, &name, now).await? {
                let cluster = found.kubernetes_cluster_id;
                let on_node = cluster.map(|id| (KUBERNETES_CLUSTER, id));
                let through = Through {
                    noun: if on_node.is_some() {
                        "Kubernetes node"
                    } else {
                        "host"
                    },
                    name: found.host_name,
                    record: on_node.or(found.host_id.map(|id| (HOST, id))),
                };
                places.push(place(Some(through), found.placement));
            }
        }
        KUBERNETES_CLUSTER => {
            let nodes = read_kubernetes_nodes_of_cluster(pool, project_id, resource.id).await?;
            for node in nodes.into_iter().take(MAX_PLACEMENTS) {
                let name = node.node_name;
                let placement =
                    placement_of_kubernetes_node(pool, project_id, resource.id, &name).await?;
                let Some(placement) = placement else {
                    continue;
                };
                // The cluster is the record's own, which everyone who may see it is told of.
                let through = Through {
                    noun: "node",
                    name,
                    record: None,
                };
                places.push(place(Some(through), placement));
            }
        }
        _ => {}
    }
    Ok(places)
}
