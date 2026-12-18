//! The project's rows the identifiers name (`SeriesResourceLinker.resolveResourceRefs`), what
//! a monitor's configuration names (`resolveResourceContextForMonitor`), and what it was linked
//! to by hand and the network devices it reports on (`resolveLinkedResourcesForMonitor`).
//!
//! Every lookup reads the monitor's own project only, as OneUptime: a stale or hostile
//! identifier can never pull a row in from another project. Lookup only - a monitor naming a
//! host that never sent data links nothing; ingest makes the rows.

use super::kinds::{ResolvedResources, ResourceKind};
use super::refs::{once, series_refs, ResourceRefs};
use super::steps::{step_refs, steps_on_current_values};
use crate::affected_resources::read_for_monitors;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// How many rows one lookup reads (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// The most network devices one monitor is read as bound to (`MAX_BOUND_NETWORK_DEVICES`): a
/// device takes its status from one monitor, and a monitor reports on one device.
const MAX_BOUND_NETWORK_DEVICES: i64 = 10;

/// How a name is matched on its kind's name column (`NameMatchMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameMatch {
    /// Byte for byte: a series' labels, which ingest wrote from the same attribute the row's
    /// name came from.
    Exact,
    /// In any case: a monitor's step, whose identifier a person typed while an agent stamped
    /// the row's name.
    CaseInsensitive,
}

/// The project's rows of one kind with these ids or names, each once, the rows of the ids first
/// (`resolveResourceIds`): each read newest first, as the services read. An id Postgres does not
/// read as one, or a name it cannot hold, fails the read, as it fails Node's.
async fn resolve_kind(
    pool: &PgPool,
    project: Uuid,
    kind: ResourceKind,
    refs: &ResourceRefs,
    name_match: NameMatch,
) -> Result<Vec<String>, sqlx::Error> {
    let mut resolved: Vec<String> = Vec::new();
    let table = kind.table();
    let ids = refs.ids(kind);
    if !ids.is_empty() {
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id"::text FROM "{table}"
               WHERE "projectId" = $1 AND "_id" = ANY($2::text[]::uuid[])
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#
        )))
        .bind(project)
        .bind(ids)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await?;
        resolved.extend(rows);
    }
    let names = refs.names(kind);
    if let (Some(column), false) = (kind.name_column(), names.is_empty()) {
        let (matched, names): (String, Vec<String>) = match name_match {
            NameMatch::Exact => (format!(r#""{column}""#), names.to_vec()),
            NameMatch::CaseInsensitive => (
                format!(r#"LOWER("{column}")"#),
                names
                    .iter()
                    .map(|name| name.to_lowercase().trim().to_string())
                    .collect(),
            ),
        };
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id"::text FROM "{table}"
               WHERE "projectId" = $1 AND {matched} = ANY($2)
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#
        )))
        .bind(project)
        .bind(&names)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await?;
        resolved.extend(rows);
    }
    Ok(once(resolved))
}

/// The databases of the project that own these canonical endpoints
/// (`resolveDatabaseServerIdsByEndpoint`): an exact match, as the endpoints are stored in the
/// same canonical form, and at most one owner each.
async fn database_servers_by_endpoint(
    pool: &PgPool,
    project: Uuid,
    endpoints: &[String],
) -> Result<Vec<String>, sqlx::Error> {
    let endpoints: Vec<String> = once(
        endpoints
            .iter()
            .filter(|endpoint| !endpoint.is_empty())
            .cloned()
            .collect(),
    );
    if endpoints.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<String> = sqlx::query_scalar(
        r#"SELECT "databaseServerId"::text FROM "DatabaseServerEndpoint"
           WHERE "projectId" = $1 AND "endpoint" = ANY($2)
             AND "databaseServerId" IS NOT NULL AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project)
    .bind(&endpoints)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await?;
    Ok(once(rows))
}

/// The project's rows the identifiers name, of each kind (`SeriesResourceLinker
/// .resolveResourceRefs`): one place, so a series' labels and a monitor's configuration can never
/// resolve one identifier to two rows. A database named both by its id and by an endpoint it owns
/// is linked once. Any lookup that fails fails it all, as Node's.
pub async fn resolve_refs(
    pool: &PgPool,
    project: Uuid,
    refs: &ResourceRefs,
    name_match: NameMatch,
) -> Result<ResolvedResources, sqlx::Error> {
    let mut resolved = ResolvedResources::default();
    for kind in ResourceKind::ALL {
        if refs.ids(kind).is_empty() && refs.names(kind).is_empty() {
            continue;
        }
        let ids = resolve_kind(pool, project, kind, refs, name_match).await?;
        resolved.merge(kind, &ids);
    }
    let by_endpoint =
        database_servers_by_endpoint(pool, project, refs.database_endpoints()).await?;
    resolved.merge(ResourceKind::DatabaseServer, &by_endpoint);
    Ok(resolved)
}

/// What a breaching series' labels name, the project's rows they are
/// (`resolveResourcesFromSeriesLabels`): matched byte for byte, as ingest wrote both.
pub async fn series_resources(
    pool: &PgPool,
    project: Uuid,
    labels: &Map<String, Value>,
    monitor_type: &str,
) -> Result<ResolvedResources, sqlx::Error> {
    let refs = series_refs(labels, monitor_type);
    if refs.is_empty() {
        return Ok(ResolvedResources::default());
    }
    resolve_refs(pool, project, &refs, NameMatch::Exact).await
}

/// What a monitor's configuration names (`resolveResourceContextForMonitor`): its steps on their
/// resources' current values, the identifiers they name, and the project's rows those are, a name
/// in any case. None for a monitor whose configuration names nothing, without a read; none when a
/// lookup fails - linking is no reason to fail what opens (Node logs it and goes on).
pub async fn configured_resources(
    pool: &PgPool,
    project: Uuid,
    monitor_id: &str,
    monitor_type: &str,
    monitor_steps: Option<&Value>,
) -> ResolvedResources {
    let current = steps_on_current_values(pool, project, monitor_type, monitor_steps).await;
    let refs = step_refs(monitor_type, current.as_ref().or(monitor_steps));
    if refs.is_empty() {
        return ResolvedResources::default();
    }
    match resolve_refs(pool, project, &refs, NameMatch::CaseInsensitive).await {
        Ok(resolved) => resolved,
        Err(error) => {
            tracing::error!(
                "Failed to resolve affected resources for monitor {monitor_id}: {error}"
            );
            ResolvedResources::default()
        }
    }
}

/// What someone linked the monitor to by hand (Monitor > Overview > Linked Resources,
/// `LinkedAffectedResources.readForMonitors`): what a website, API or synthetic monitor watches,
/// which its configuration cannot name.
pub async fn linked_by_hand(
    pool: &PgPool,
    project: Uuid,
    monitor: Uuid,
) -> Result<ResolvedResources, sqlx::Error> {
    let mut linked = ResolvedResources::default();
    for resource in read_for_monitors(pool, project, &[monitor]).await? {
        if let Some(kind) = ResourceKind::of_linked(resource.resource_type) {
            linked.merge(kind, &[resource.id.to_string()]);
        }
    }
    Ok(linked)
}

/// The network devices a monitor reports on without its steps naming them
/// (`resolveNetworkDevicesTheMonitorReportsOn`): the devices bound to it - whose monitoring
/// method is Monitor (`NetworkDevice.monitorId`) - then the device a discovery import made it for
/// (`autoProvisionedNetworkDeviceId`) and the one a person tied it to (`networkDeviceId`), each
/// once and still the project's.
pub async fn network_devices_reported_on(
    pool: &PgPool,
    project: Uuid,
    monitor: Uuid,
) -> Result<Vec<String>, sqlx::Error> {
    let own = sqlx::query(
        r#"SELECT "autoProvisionedNetworkDeviceId", "networkDeviceId" FROM "Monitor"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(monitor)
    .bind(project)
    .fetch_optional(pool)
    .await?;
    let mut own_devices: Vec<Uuid> = Vec::new();
    if let Some(row) = own {
        for column in ["autoProvisionedNetworkDeviceId", "networkDeviceId"] {
            if let Some(device) = row.try_get::<Option<Uuid>, _>(column)? {
                if !own_devices.contains(&device) {
                    own_devices.push(device);
                }
            }
        }
    }
    let bound: Vec<String> = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "monitorId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project)
    .bind(monitor)
    .bind(MAX_BOUND_NETWORK_DEVICES)
    .fetch_all(pool)
    .await?;
    let made_for: Vec<String> = if own_devices.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar(
            r#"SELECT "_id"::text FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC"#,
        )
        .bind(project)
        .bind(&own_devices)
        .fetch_all(pool)
        .await?
    };
    Ok(once(
        bound
            .into_iter()
            .chain(made_for)
            .map(|id| id.to_lowercase())
            .collect(),
    ))
}

/// What a monitor's records are about by hand (`resolveLinkedResourcesForMonitor`): what it was
/// linked to, then the network devices it reports on. A device read that fails costs the devices
/// alone; a read of what it was linked to that fails links nothing.
pub async fn linked_resources(pool: &PgPool, project: Uuid, monitor_id: &str) -> ResolvedResources {
    let Ok(monitor) = Uuid::parse_str(monitor_id) else {
        return ResolvedResources::default();
    };
    let mut linked = match linked_by_hand(pool, project, monitor).await {
        Ok(linked) => linked,
        Err(error) => {
            tracing::error!("Failed to read the linked resources of monitor {monitor_id}: {error}");
            return ResolvedResources::default();
        }
    };
    match network_devices_reported_on(pool, project, monitor).await {
        Ok(devices) => linked.merge(ResourceKind::NetworkDevice, &devices),
        Err(error) => tracing::error!(
            "Failed to read the network devices monitor {monitor_id} reports on: {error}"
        ),
    }
    linked
}
