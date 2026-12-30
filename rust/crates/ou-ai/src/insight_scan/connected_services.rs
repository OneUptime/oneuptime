//! Service Map topology reads for AI Insights priority scoring and for which insights belong
//! together (Node's `ConnectedServices.readBlastRadiusByServiceId` and
//! `readAdjacentServiceIdsByServiceId`).
//!
//! Reads `"InventoryItem"` rows (`"resourceType" = 'Service'`) and
//! `"InventoryItemRelationship"` rows (`"relationshipType" = 'depends-on'`)
//! scoped to one project, bounded to `MAX_RECORDS_READ`.

use std::collections::{HashMap, HashSet};

use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The most records, inventory items, or relationships one read takes (`MAX_RECORDS_READ`).
pub(crate) const MAX_RECORDS_READ: i64 = 500;

/// Stored string value of `EntityRelationshipType.DependsOn`.
const RELATIONSHIP_DEPENDS_ON: &str = "depends-on";

/// Per-service blast radius on the Service Map, excluding the service itself
/// (`ServiceBlastRadius`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ServiceBlastRadius {
    /// Distinct project services connected in either direction (callers + callees).
    pub connected_service_count: usize,
    /// Distinct project services that depend on (call) this service.
    pub dependent_service_count: usize,
}

/// The services next to each requested one on the Service Map.
#[derive(Debug, Clone, Default)]
pub(crate) struct ServiceGraph {
    connected_by_service: HashMap<String, HashSet<String>>,
    dependents_by_service: HashMap<String, HashSet<String>>,
    has_any_service_edge: bool,
}

impl ServiceGraph {
    /// Whether the service `caller` calls the service `called`, one of those that were asked for.
    pub(crate) fn calls(&self, caller: Uuid, called: Uuid) -> bool {
        self.dependents_by_service
            .get(&called.to_string())
            .is_some_and(|callers| callers.contains(&caller.to_string()))
    }

    /// Each service's blast radius, of the services that `counts` says to count. Empty when none
    /// of them has a Service Map relationship, so projects without topology data are not
    /// penalized as isolated.
    pub(crate) fn blast_radius(
        &self,
        counts: &impl Fn(&str) -> bool,
    ) -> HashMap<String, ServiceBlastRadius> {
        let size = |services: &HashSet<String>| services.iter().filter(|id| counts(id)).count();
        let radius: HashMap<String, ServiceBlastRadius> = self
            .connected_by_service
            .iter()
            .map(|(service_id, connected)| {
                let dependents = self.dependents_by_service.get(service_id);
                let radius = ServiceBlastRadius {
                    connected_service_count: size(connected),
                    dependent_service_count: dependents.map_or(0, size),
                };
                (service_id.clone(), radius)
            })
            .collect();
        if radius.values().all(|it| it.connected_service_count == 0) {
            return HashMap::new();
        }
        radius
    }
}

fn normalize_service_key(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

/// Per-service 1-hop Service Map adjacency in a single bounded batch: for each
/// requested service id that has at least one connected project Service
/// (caller or callee), returns the set of connected lowercase service ids
/// (excluding the service itself and non-Service nodes).
pub async fn read_adjacent_service_ids_by_service_id<I, S>(
    pool: &PgPool,
    project_id: Uuid,
    service_ids: I,
) -> Result<HashMap<String, HashSet<String>>, sqlx::Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let graph = read_service_graph(pool, project_id, service_ids).await?;
    if !graph.has_any_service_edge {
        return Ok(HashMap::new());
    }

    let mut result = HashMap::new();
    for (service_id, connected_set) in graph.connected_by_service {
        if !connected_set.is_empty() {
            result.insert(service_id, connected_set);
        }
    }

    Ok(result)
}

/// What is next to the services on the Service Map, in a single bounded batch.
pub(crate) async fn read_service_graph<I, S>(
    pool: &PgPool,
    project_id: Uuid,
    service_ids: I,
) -> Result<ServiceGraph, sqlx::Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut connected_by_service: HashMap<String, HashSet<String>> = HashMap::new();
    let mut dependents_by_service: HashMap<String, HashSet<String>> = HashMap::new();
    let mut requested_uuids: Vec<Uuid> = Vec::new();
    let mut requested_set: HashSet<String> = HashSet::new();

    for raw in service_ids {
        let normalized = normalize_service_key(raw.as_ref());
        if normalized.is_empty() || requested_set.contains(&normalized) {
            continue;
        }
        let Ok(uuid) = Uuid::parse_str(&normalized) else {
            continue;
        };
        requested_set.insert(normalized);
        requested_uuids.push(uuid);
        if requested_uuids.len() >= usize::try_from(MAX_RECORDS_READ).unwrap_or(500) {
            break;
        }
    }

    if requested_uuids.is_empty() {
        return Ok(ServiceGraph {
            connected_by_service,
            dependents_by_service,
            has_any_service_edge: false,
        });
    }

    let item_rows = sqlx::query(
        r#"SELECT "entityKey", "resourceId"
           FROM "InventoryItem"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "resourceType" = 'Service'
             AND "resourceId" = ANY($2)
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&requested_uuids)
    .bind(MAX_RECORDS_READ)
    .fetch_all(pool)
    .await?;

    let mut entity_key_to_service_id: HashMap<String, String> = HashMap::new();
    let mut keys: Vec<String> = Vec::new();

    for row in item_rows {
        let entity_key: Option<String> = row.try_get("entityKey")?;
        let resource_id: Option<Uuid> = row.try_get("resourceId")?;
        let (Some(entity_key), Some(resource_id)) = (entity_key, resource_id) else {
            continue;
        };
        if entity_key.is_empty() {
            continue;
        }
        let service_id = normalize_service_key(&resource_id.to_string());
        if !entity_key_to_service_id.contains_key(&entity_key) {
            entity_key_to_service_id.insert(entity_key.clone(), service_id);
            keys.push(entity_key);
        }
    }

    if keys.is_empty() {
        return Ok(ServiceGraph {
            connected_by_service,
            dependents_by_service,
            has_any_service_edge: false,
        });
    }

    let (calls, callers) = tokio::try_join!(
        sqlx::query(
            r#"SELECT "fromEntityKey", "toEntityKey"
               FROM "InventoryItemRelationship"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "relationshipType" = $2
                 AND "fromEntityKey" = ANY($3)
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(RELATIONSHIP_DEPENDS_ON)
        .bind(&keys)
        .bind(MAX_RECORDS_READ)
        .fetch_all(pool),
        sqlx::query(
            r#"SELECT "fromEntityKey", "toEntityKey"
               FROM "InventoryItemRelationship"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "relationshipType" = $2
                 AND "toEntityKey" = ANY($3)
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(RELATIONSHIP_DEPENDS_ON)
        .bind(&keys)
        .bind(MAX_RECORDS_READ)
        .fetch_all(pool),
    )?;

    if calls.is_empty() && callers.is_empty() {
        return Ok(ServiceGraph {
            connected_by_service,
            dependents_by_service,
            has_any_service_edge: false,
        });
    }

    let mut edges: Vec<(String, String)> = Vec::with_capacity(calls.len() + callers.len());
    let mut neighbour_keys: Vec<String> = Vec::new();
    let mut neighbour_key_seen: HashSet<String> = HashSet::new();

    for row in calls.into_iter().chain(callers) {
        let from_key: String = row
            .try_get::<Option<String>, _>("fromEntityKey")?
            .unwrap_or_default();
        let to_key: String = row
            .try_get::<Option<String>, _>("toEntityKey")?
            .unwrap_or_default();
        for key in [&from_key, &to_key] {
            if !key.is_empty()
                && !entity_key_to_service_id.contains_key(key.as_str())
                && neighbour_key_seen.insert(key.clone())
                && neighbour_keys.len() < usize::try_from(MAX_RECORDS_READ).unwrap_or(500)
            {
                neighbour_keys.push(key.clone());
            }
        }
        edges.push((from_key, to_key));
    }

    if !neighbour_keys.is_empty() {
        let neighbour_rows = sqlx::query(
            r#"SELECT "entityKey", "resourceId"
               FROM "InventoryItem"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "resourceType" = 'Service'
                 AND "entityKey" = ANY($2)
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&neighbour_keys)
        .bind(MAX_RECORDS_READ)
        .fetch_all(pool)
        .await?;

        for row in neighbour_rows {
            let entity_key: Option<String> = row.try_get("entityKey")?;
            let resource_id: Option<Uuid> = row.try_get("resourceId")?;
            if let (Some(entity_key), Some(resource_id)) = (entity_key, resource_id) {
                if !entity_key.is_empty() {
                    entity_key_to_service_id
                        .insert(entity_key, normalize_service_key(&resource_id.to_string()));
                }
            }
        }
    }

    for service_id in entity_key_to_service_id.values() {
        if requested_set.contains(service_id) {
            connected_by_service.entry(service_id.clone()).or_default();
            dependents_by_service.entry(service_id.clone()).or_default();
        }
    }

    let mut seen_edges: HashSet<(String, String)> = HashSet::new();

    for (from_key, to_key) in edges {
        if from_key.is_empty() || to_key.is_empty() {
            continue;
        }
        if !seen_edges.insert((from_key.clone(), to_key.clone())) {
            continue;
        }
        let Some(from_service_id) = entity_key_to_service_id.get(&from_key) else {
            continue;
        };
        let Some(to_service_id) = entity_key_to_service_id.get(&to_key) else {
            continue;
        };
        if from_service_id == to_service_id {
            continue;
        }

        if requested_set.contains(from_service_id) {
            if let Some(set) = connected_by_service.get_mut(from_service_id) {
                set.insert(to_service_id.clone());
            }
        }
        if requested_set.contains(to_service_id) {
            if let Some(set) = connected_by_service.get_mut(to_service_id) {
                set.insert(from_service_id.clone());
            }
            if let Some(set) = dependents_by_service.get_mut(to_service_id) {
                set.insert(from_service_id.clone());
            }
        }
    }

    let has_any_service_edge = connected_by_service.values().any(|n| !n.is_empty());

    Ok(ServiceGraph {
        connected_by_service,
        dependents_by_service,
        has_any_service_edge,
    })
}

#[cfg(test)]
#[path = "connected_services_tests.rs"]
mod coverage_tests;
