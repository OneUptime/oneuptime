//! The resources a sidebar lists: every service, host or cluster the project has, read from
//! Postgres and searched there by name, with the rows each has in the window (Node's
//! `ResourceFacetPlanner` and `ResourceFacetResolver`).

use super::*;
use ou_db_pg::escape_like_literal;
use sqlx::{PgPool, Row};

/// Where the resources of a facet are kept.
struct ResourceTable {
    name: &'static str,
    /// What telemetry calls the resource, where that is not its name: searched beside the name,
    /// and shown for a resource that has none.
    identifier: Option<&'static str>,
    /// Which of its rows are values of the facet, as SQL.
    only: &'static str,
}

fn resource_table(facet_key: &str) -> Option<ResourceTable> {
    let of = |name, identifier| ResourceTable {
        name,
        identifier,
        only: "",
    };
    Some(match normalize_facet_key(facet_key) {
        "primaryEntityId" => of("Service", None),
        "hostId" => of("Host", Some("hostIdentifier")),
        "dockerHostId" => of("DockerHost", Some("hostIdentifier")),
        "podmanHostId" => of("PodmanHost", Some("hostIdentifier")),
        "kubernetesClusterId" => of("KubernetesCluster", Some("clusterIdentifier")),
        "dockerSwarmClusterId" => of("DockerSwarmCluster", Some("swarmId")),
        "proxmoxClusterId" => of("ProxmoxCluster", None),
        "openStackCloudId" => of("OpenStackCloud", None),
        "vmwareVCenterId" => of("VMwareVCenter", None),
        "xcpNgPoolId" => of("XcpNgPool", Some("poolIdentifier")),
        "cephClusterId" => of("CephCluster", Some("fsid")),
        "storageArrayId" => of("StorageArray", Some("systemId")),
        "serverlessFunctionId" => of("ServerlessFunction", Some("functionIdentifier")),
        // Only an environment is ever what a row belongs to.
        "cloudResourceId" => ResourceTable {
            only: r#" AND "cloudResourceKind" = 'environment'"#,
            ..of("CloudResource", Some("resourceIdentifier"))
        },
        "rumApplicationId" => of("RumApplication", Some("appIdentifier")),
        "iotFleetId" => of("IoTFleet", None),
        "databaseServerId" => of("DatabaseServer", Some("databaseIdentifier")),
        _ => return None,
    })
}

/// A resource as its table holds it.
#[derive(Debug, Clone)]
pub(super) struct ListedResource {
    id: String,
    name: String,
}

/// A facet, and what is searched in it.
pub(super) struct AskedFacet<'a> {
    pub(super) key: &'a str,
    pub(super) search: Option<&'a str>,
}

/// The resources of each facet asked for that is one of resources, the newest `limit` of each:
/// those whose telemetry `scope` lets the caller read, and whose name holds what is searched.
pub(super) async fn list_resources(
    pool: &PgPool,
    project_id: &str,
    scope: &TelemetryReadScope,
    facets: &[AskedFacet<'_>],
    limit: u64,
) -> Result<HashMap<String, Vec<ListedResource>>, AnalyticsApiError> {
    let asked: Vec<(&AskedFacet<'_>, ResourceTable)> = facets
        .iter()
        .filter_map(|facet| Some((facet, resource_table(facet.key)?)))
        .collect();
    let mut listed: HashMap<String, Vec<ListedResource>> = asked
        .iter()
        .map(|(facet, _)| (facet.key.to_string(), Vec::new()))
        .collect();
    let readable = scope.normalized_readable_ids().map(uuids);
    if asked.is_empty() || readable.as_ref().is_some_and(Vec::is_empty) {
        return Ok(listed);
    }
    let project = Uuid::parse_str(project_id.trim())
        .map_err(|_| AnalyticsApiError::BadData("Invalid Project ID".into()))?;

    // One question for all of them: a sidebar asks for some twenty at once.
    let mut searches = Vec::new();
    let mut parts = Vec::with_capacity(asked.len());
    for (facet, table) in &asked {
        let identifier = table
            .identifier
            .map_or_else(|| "NULL".to_string(), |column| format!(r#""{column}""#));
        let mut found = String::new();
        if let Some(search) = facet.search {
            searches.push(format!("%{}%", escape_like_literal(search)));
            // Behind the four parameters every part shares.
            let place = searches.len() + 4;
            found = format!(r#" AND ("name" ILIKE ${place} ESCAPE '\'"#);
            if table.identifier.is_some() {
                found.push_str(&format!(r#" OR {identifier} ILIKE ${place} ESCAPE '\'"#));
            }
            found.push(')');
        }
        parts.push(format!(
            r#"(SELECT '{key}' AS facet, _id, "name"::text AS name, {identifier}::text AS identifier
                FROM "{table}"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL{only}
                  AND ($2::uuid[] IS NULL OR _id = ANY($2)) AND _id <> ALL($3){found}
                ORDER BY "createdAt" DESC LIMIT $4)"#,
            key = facet.key,
            table = table.name,
            only = table.only,
        ));
    }
    let sql = parts.join(" UNION ALL ");
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project)
        .bind(readable)
        .bind(uuids(scope.normalized_blocked_ids()))
        .bind(i64::try_from(limit).unwrap_or(i64::MAX));
    for search in searches {
        query = query.bind(search);
    }
    let failed = |error: sqlx::Error| {
        AnalyticsApiError::Internal(format!(
            "The resources of a sidebar could not be read: {error}"
        ))
    };
    for row in query.fetch_all(pool).await.map_err(failed)? {
        let facet: String = row.try_get("facet").map_err(failed)?;
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let name: Option<String> = row.try_get("name").map_err(failed)?;
        let identifier: Option<String> = row.try_get("identifier").map_err(failed)?;
        listed.entry(facet).or_default().push(ListedResource {
            id: id.to_string(),
            name: [name, identifier]
                .into_iter()
                .flatten()
                .find(|name| !name.is_empty())
                .unwrap_or_else(|| "Unknown".to_string()),
        });
    }
    Ok(listed)
}

fn uuids(ids: Vec<String>) -> Vec<Uuid> {
    ids.iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect()
}

pub(super) fn ids_of(listed: &[ListedResource]) -> Vec<String> {
    listed.iter().map(|resource| resource.id.clone()).collect()
}

/// The values of a facet: the resources listed, those with the most rows of `counted` first,
/// and those without any too.
pub(super) fn with_counts(mut listed: Vec<ListedResource>, counted: &[Value]) -> Vec<Value> {
    let counts: HashMap<&str, u64> = counted
        .iter()
        .filter_map(|value| Some((value["value"].as_str()?, json_to_u64(value.get("count")))))
        .collect();
    let count = |resource: &ListedResource| counts.get(resource.id.as_str()).copied().unwrap_or(0);
    listed.sort_by_cached_key(|resource| {
        (
            std::cmp::Reverse(count(resource)),
            resource.name.to_lowercase(),
            resource.name.clone(),
        )
    });
    listed
        .into_iter()
        .map(|resource| {
            json!({
                "count": count(&resource),
                "value": resource.id,
                "displayName": resource.name,
            })
        })
        .collect()
}
