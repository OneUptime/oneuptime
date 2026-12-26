//! Topology service-map, infrastructure, collection, and entity graph evaluators.

use super::*;
use crate::state::{TopologyInventoryItemRecord, TopologyInventoryRelationshipRecord};
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

// ============================================================================
// Pure In-Memory Evaluation Engine (`InMemoryPlatformStore` + unit tests)
// ============================================================================

/// A connection's calls, errors and average duration.
type Figures = (Option<i64>, Option<i64>, Option<i64>);

/// What was counted of a connection, or nothing when that was before `counted_since`.
fn figures_of(
    r: &TopologyInventoryRelationshipRecord,
    counted_since: Option<DateTime<Utc>>,
) -> Figures {
    let is_shown = counted_since
        .is_none_or(|since| r.last_seen_at.is_some_and(|counted_at| counted_at >= since));
    if is_shown {
        (r.call_count, r.error_count, r.avg_duration_ms)
    } else {
        (None, None, None)
    }
}

/// Returns `true` if `item` counts as active for `range_start` (`activeSql`).
pub fn is_entity_active(item: &TopologyInventoryItemRecord, range_start: DateTime<Utc>) -> bool {
    if !item.source.is_empty() && item.source != ENTITY_SOURCE_DISCOVERED {
        return true;
    }
    match item.last_seen_at {
        None => true,
        Some(ts) => ts >= range_start,
    }
}

/// Picks the winning live row per `entity_key` (`createdAt ASC, _id DESC`).
pub(super) fn live_winners_by_key<'a>(
    items: &'a [TopologyInventoryItemRecord],
    project_id: &str,
) -> HashMap<&'a str, &'a TopologyInventoryItemRecord> {
    let mut winners: HashMap<&'a str, &'a TopologyInventoryItemRecord> = HashMap::new();
    for item in items {
        if item.project_id != project_id || item.is_archived {
            continue;
        }
        winners
            .entry(item.entity_key.as_str())
            .and_modify(|current| {
                let candidate_better = item.created_at < current.created_at
                    || (item.created_at == current.created_at && item.id > current.id);
                if candidate_better {
                    *current = item;
                }
            })
            .or_insert(item);
    }
    winners
}

pub(super) fn lean_entity_json(item: &TopologyInventoryItemRecord) -> Map<String, Value> {
    let mut obj = Map::new();
    obj.insert("key".to_string(), Value::String(item.entity_key.clone()));
    obj.insert("type".to_string(), Value::String(item.entity_type.clone()));
    obj.insert(
        "name".to_string(),
        match &item.display_name {
            Some(name) => Value::String(name.clone()),
            None => Value::Null,
        },
    );
    obj.insert("source".to_string(), Value::String(item.source.clone()));
    obj.insert(
        "lastSeenAt".to_string(),
        match item.last_seen_at {
            Some(ts) => json!(ts.timestamp_millis()),
            None => Value::Null,
        },
    );
    obj
}

pub(super) fn service_map_entity_json(item: &TopologyInventoryItemRecord) -> Value {
    let mut obj = lean_entity_json(item);
    if let Some(desc) = filter_service_map_string_bag(item.descriptive_attributes.as_ref()) {
        obj.insert("descriptiveAttributes".to_string(), Value::Object(desc));
    }
    if let Some(ident) = filter_service_map_string_bag(item.identifying_attributes.as_ref()) {
        obj.insert("identifyingAttributes".to_string(), Value::Object(ident));
    }
    Value::Object(obj)
}

pub(super) fn matches_name_terms(display_name: Option<&str>, name_terms: &[String]) -> bool {
    if name_terms.is_empty() {
        return true;
    }
    let Some(name) = display_name else {
        return false;
    };
    let lower = name.to_lowercase();
    name_terms.iter().all(|term| lower.contains(term.as_str()))
}

/// Evaluates `POST /telemetry/topology/service-map` over in-memory inventory slices.
pub fn evaluate_service_map(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    range_start: DateTime<Utc>,
    generated_at: DateTime<Utc>,
) -> Value {
    let winners = live_winners_by_key(items, project_id);
    let mut services: Vec<&TopologyInventoryItemRecord> = winners
        .values()
        .copied()
        .filter(|item| item.entity_type == ENTITY_TYPE_SERVICE)
        .collect();
    services.sort_by(|a, b| a.entity_key.cmp(&b.entity_key));

    let total_services = services.len();
    if total_services == 0 {
        return empty_service_map_response(range_start, generated_at);
    }
    if services.len() > MAX_SERVICE_MAP_ENTITIES {
        services.truncate(MAX_SERVICE_MAP_ENTITIES);
    }
    let service_keys: HashSet<&str> = services.iter().map(|s| s.entity_key.as_str()).collect();

    let mut deps: Vec<&TopologyInventoryRelationshipRecord> = relationships
        .iter()
        .filter(|r| {
            r.project_id == project_id
                && r.relationship_type == REL_DEPENDS_ON
                && r.from_entity_key != r.to_entity_key
                && r.last_seen_at.is_some_and(|ts| ts >= range_start)
                && service_keys.contains(r.from_entity_key.as_str())
        })
        .collect();
    deps.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    let total_deps = deps.len();
    if deps.len() > MAX_SERVICE_MAP_DEPENDENCIES {
        deps.truncate(MAX_SERVICE_MAP_DEPENDENCIES);
    }
    let dependency_truncation = if total_deps > deps.len() {
        json!({ "shown": deps.len(), "total": total_deps })
    } else {
        Value::Null
    };

    let callee_keys: BTreeSet<&str> = deps
        .iter()
        .map(|d| d.to_entity_key.as_str())
        .filter(|k| !service_keys.contains(k))
        .collect();

    let mut callees: Vec<&TopologyInventoryItemRecord> = callee_keys
        .iter()
        .filter_map(|k| winners.get(k).copied())
        .filter(|item| item.entity_type != ENTITY_TYPE_SERVICE)
        .collect();
    callees.sort_by(|a, b| a.entity_key.cmp(&b.entity_key));
    let total_callees = callees.len();
    let remaining_cap = MAX_SERVICE_MAP_ENTITIES.saturating_sub(services.len());
    if callees.len() > remaining_cap {
        callees.truncate(remaining_cap);
    }

    let mut entities = Vec::with_capacity(services.len() + callees.len());
    for s in &services {
        entities.push(service_map_entity_json(s));
    }
    for c in &callees {
        entities.push(service_map_entity_json(c));
    }
    let entity_total = total_services + total_callees;
    let entity_truncation = if entity_total > entities.len() {
        json!({ "shown": entities.len(), "total": entity_total })
    } else {
        Value::Null
    };

    let mut distinct_placements: BTreeSet<(&str, &str)> = BTreeSet::new();
    for r in relationships {
        if r.project_id == project_id
            && r.last_seen_at.is_some_and(|ts| ts >= range_start)
            && is_placement_relationship_type(&r.relationship_type)
            && service_keys.contains(r.from_entity_key.as_str())
        {
            distinct_placements.insert((r.from_entity_key.as_str(), r.to_entity_key.as_str()));
        }
    }
    let mut runs_on_map: BTreeMap<(&str, &str), (usize, usize)> = BTreeMap::new();
    for (svc, target_key) in distinct_placements {
        if let Some(target) = winners.get(target_key) {
            let entry = runs_on_map
                .entry((svc, target.entity_type.as_str()))
                .or_insert((0, 0));
            entry.1 += 1;
            if is_entity_active(target, range_start) {
                entry.0 += 1;
            }
        }
    }
    let runs_on: Vec<Value> = runs_on_map
        .into_iter()
        .map(|((service, entity_type), (active, total))| {
            json!({
                "service": service,
                "type": entity_type,
                "active": active,
                "total": total,
            })
        })
        .collect();

    let counted_since = Some(calls_counted_since(generated_at));
    let dependencies: Vec<Value> = deps
        .iter()
        .map(|r| {
            let (call_count, error_count, avg_duration_ms) = figures_of(r, counted_since);
            json!({
                "from": r.from_entity_key,
                "to": r.to_entity_key,
                "callCount": call_count,
                "errorCount": error_count,
                "avgDurationMs": avg_duration_ms,
            })
        })
        .collect();

    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(range_start),
        "generatedAt": iso_ms(generated_at),
        "entities": entities,
        "dependencies": dependencies,
        "runsOn": runs_on,
        "entityTruncation": entity_truncation,
        "dependencyTruncation": dependency_truncation,
    })
}

/// Evaluates `POST /telemetry/topology/infrastructure` over in-memory inventory slices.
pub fn evaluate_infrastructure(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    range_start: DateTime<Utc>,
    generated_at: DateTime<Utc>,
) -> Value {
    let live_items: Vec<&TopologyInventoryItemRecord> = items
        .iter()
        .filter(|i| i.project_id == project_id && !i.is_archived)
        .collect();
    if live_items.is_empty() {
        return empty_infrastructure_response(range_start, generated_at);
    }

    // Type counts over live infrastructure rows (matches infrastructureTypeCountsStatement).
    type TypeCountStats = (usize, usize, Option<i64>, Option<i64>);
    let mut type_stats: BTreeMap<&str, TypeCountStats> = BTreeMap::new();
    for item in &live_items {
        if !is_topology_infrastructure_type(&item.entity_type) {
            continue;
        }
        let active = is_entity_active(item, range_start);
        let ts = item.last_seen_at.map(|d| d.timestamp_millis());
        let entry = type_stats
            .entry(item.entity_type.as_str())
            .or_insert((0, 0, None, None));
        entry.0 += 1;
        if let Some(t) = ts {
            entry.2 = Some(entry.2.map_or(t, |cur| cur.max(t)));
        }
        if active {
            entry.1 += 1;
            if let Some(t) = ts {
                entry.3 = Some(entry.3.map_or(t, |cur| cur.max(t)));
            }
        }
    }

    let mut collected_types: HashSet<&str> = HashSet::new();
    let mut collections: Vec<Value> = Vec::new();
    let mut collection_total_resources: usize = 0;
    let mut collection_active_resources: usize = 0;
    for (entity_type, (total, active, last_seen, active_last_seen)) in &type_stats {
        if is_flat_infrastructure_type(entity_type) && *total > INLINE_FLAT_ITEMS_PER_TYPE {
            collected_types.insert(entity_type);
            collection_total_resources += *total;
            collection_active_resources += *active;
            collections.push(json!({
                "type": entity_type,
                "total": total,
                "active": active,
                "lastSeenAt": last_seen,
                "activeLastSeenAt": active_last_seen,
            }));
        }
    }

    let winners = live_winners_by_key(items, project_id);

    let mut all_nodes: Vec<&TopologyInventoryItemRecord> = winners
        .values()
        .copied()
        .filter(|i| {
            is_topology_infrastructure_type(&i.entity_type)
                && !collected_types.contains(i.entity_type.as_str())
        })
        .collect();
    all_nodes.sort_by(|a, b| {
        a.entity_type
            .cmp(&b.entity_type)
            .then_with(|| a.entity_key.cmp(&b.entity_key))
    });

    let total_nodes = all_nodes.len();
    let total_active_nodes = all_nodes
        .iter()
        .filter(|n| is_entity_active(n, range_start))
        .count();

    let node_by_key_all: HashMap<&str, (&TopologyInventoryItemRecord, bool)> = all_nodes
        .iter()
        .map(|n| {
            (
                n.entity_key.as_str(),
                (*n, is_entity_active(n, range_start)),
            )
        })
        .collect();

    // Compute best parent & best active parent across ALL nodes (matching SQL `nodes` CTE).
    let mut best_parent: HashMap<&str, (i32, i32, &str, &str, bool)> = HashMap::new();
    let mut best_active_parent: HashMap<&str, (i32, i32, &str, &str)> = HashMap::new();
    for r in relationships {
        if r.project_id != project_id
            || r.from_entity_key == r.to_entity_key
            || !r.last_seen_at.is_some_and(|ts| ts >= range_start)
        {
            continue;
        }
        let Some(priority) = nesting_relationship_priority(&r.relationship_type) else {
            continue;
        };
        let Some(&(child, _)) = node_by_key_all.get(r.from_entity_key.as_str()) else {
            continue;
        };
        if !is_nestable_child_type(&child.entity_type) {
            continue;
        }
        let Some(&(parent, parent_active)) = node_by_key_all.get(r.to_entity_key.as_str()) else {
            continue;
        };
        let Some(specificity) = container_specificity(&parent.entity_type) else {
            continue;
        };
        let child_key = child.entity_key.as_str();
        let parent_key = parent.entity_key.as_str();
        let via = r.relationship_type.as_str();

        best_parent
            .entry(child_key)
            .and_modify(|cur| {
                let better =
                    (priority, specificity, Reverse(parent_key)) > (cur.0, cur.1, Reverse(cur.2));
                if better {
                    *cur = (priority, specificity, parent_key, via, parent_active);
                }
            })
            .or_insert((priority, specificity, parent_key, via, parent_active));

        if parent_active {
            best_active_parent
                .entry(child_key)
                .and_modify(|cur| {
                    let better = (priority, specificity, Reverse(parent_key))
                        > (cur.0, cur.1, Reverse(cur.2));
                    if better {
                        *cur = (priority, specificity, parent_key, via);
                    }
                })
                .or_insert((priority, specificity, parent_key, via));
        }
    }

    let shipped_nodes = if all_nodes.len() > MAX_INFRASTRUCTURE_NODES {
        &all_nodes[..MAX_INFRASTRUCTURE_NODES]
    } else {
        &all_nodes[..]
    };
    let node_index_by_key: HashMap<&str, usize> = shipped_nodes
        .iter()
        .enumerate()
        .map(|(idx, n)| (n.entity_key.as_str(), idx))
        .collect();

    let nodes_json: Vec<Value> = shipped_nodes
        .iter()
        .map(|n| {
            let mut obj = lean_entity_json(n);
            if let Some(&(_, _, parent_key, via, parent_active)) =
                best_parent.get(n.entity_key.as_str())
            {
                if let Some(&parent_idx) = node_index_by_key.get(parent_key) {
                    obj.insert("parent".to_string(), json!(parent_idx));
                    obj.insert("parentVia".to_string(), Value::String(via.to_string()));
                    if !parent_active {
                        match best_active_parent.get(n.entity_key.as_str()).and_then(
                            |&(_, _, ak, av)| node_index_by_key.get(ak).map(|&idx| (idx, av)),
                        ) {
                            Some((active_idx, active_via)) => {
                                obj.insert("activeParent".to_string(), json!(active_idx));
                                obj.insert(
                                    "activeParentVia".to_string(),
                                    Value::String(active_via.to_string()),
                                );
                            }
                            None => {
                                obj.insert("activeParent".to_string(), json!(-1));
                            }
                        }
                    }
                }
            }
            Value::Object(obj)
        })
        .collect();

    let truncation = if total_nodes > shipped_nodes.len() {
        json!({ "shown": shipped_nodes.len(), "total": total_nodes })
    } else {
        Value::Null
    };

    let mut services: Vec<&TopologyInventoryItemRecord> = winners
        .values()
        .copied()
        .filter(|i| i.entity_type == ENTITY_TYPE_SERVICE)
        .collect();
    services.sort_by(|a, b| a.entity_key.cmp(&b.entity_key));

    let services_json: Vec<Value> = services
        .iter()
        .map(|s| {
            json!({
                "key": s.entity_key,
                "name": s.display_name,
            })
        })
        .collect();

    let (placements, infra_deps, dependency_truncation) =
        build_infrastructure_service_placements_and_deps(
            relationships,
            project_id,
            range_start,
            calls_counted_since(generated_at),
            &services,
            shipped_nodes,
            &node_index_by_key,
        );

    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(range_start),
        "generatedAt": iso_ms(generated_at),
        "nodes": nodes_json,
        "services": services_json,
        "placements": placements,
        "dependencies": infra_deps,
        "dependencyTruncation": dependency_truncation,
        "collections": collections,
        "totals": {
            "resources": total_nodes + collection_total_resources,
            "activeResources": total_active_nodes + collection_active_resources,
        },
        "truncation": truncation,
    })
}

fn build_infrastructure_service_placements_and_deps(
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    range_start: DateTime<Utc>,
    counted_since: DateTime<Utc>,
    services: &[&TopologyInventoryItemRecord],
    shipped_nodes: &[&TopologyInventoryItemRecord],
    node_index_by_key: &HashMap<&str, usize>,
) -> (Vec<[usize; 2]>, Vec<Value>, Value) {
    let mut placements: Vec<[usize; 2]> = Vec::new();
    let mut infra_deps: Vec<Value> = Vec::new();
    let mut dependency_truncation = Value::Null;

    if services.is_empty() || shipped_nodes.is_empty() {
        return (placements, infra_deps, dependency_truncation);
    }

    let service_index_by_key: HashMap<&str, usize> = services
        .iter()
        .enumerate()
        .map(|(idx, s)| (s.entity_key.as_str(), idx))
        .collect();

    let mut placement_set: BTreeSet<(usize, usize)> = BTreeSet::new();
    for r in relationships {
        if r.project_id == project_id
            && r.last_seen_at.is_some_and(|ts| ts >= range_start)
            && is_placement_relationship_type(&r.relationship_type)
        {
            if let (Some(&svc_idx), Some(&node_idx)) = (
                service_index_by_key.get(r.from_entity_key.as_str()),
                node_index_by_key.get(r.to_entity_key.as_str()),
            ) {
                placement_set.insert((svc_idx, node_idx));
            }
        }
    }
    placements = placement_set.into_iter().map(|(s, n)| [s, n]).collect();

    let placed_service_indexes: BTreeSet<usize> = placements.iter().map(|p| p[0]).collect();
    if placed_service_indexes.len() >= 2 {
        let placed_keys: HashSet<&str> = placed_service_indexes
            .iter()
            .filter_map(|&idx| services.get(idx).map(|s| s.entity_key.as_str()))
            .collect();
        let mut dep_rows: Vec<&TopologyInventoryRelationshipRecord> = relationships
            .iter()
            .filter(|r| {
                r.project_id == project_id
                    && r.relationship_type == REL_DEPENDS_ON
                    && r.from_entity_key != r.to_entity_key
                    && r.last_seen_at.is_some_and(|ts| ts >= range_start)
                    && placed_keys.contains(r.from_entity_key.as_str())
                    && placed_keys.contains(r.to_entity_key.as_str())
            })
            .collect();
        dep_rows.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        let total_dep_rows = dep_rows.len();
        if dep_rows.len() > MAX_SERVICE_MAP_DEPENDENCIES {
            dep_rows.truncate(MAX_SERVICE_MAP_DEPENDENCIES);
        }
        if total_dep_rows > dep_rows.len() {
            dependency_truncation = json!({
                "shown": dep_rows.len(),
                "total": total_dep_rows,
            });
        }
        let mut mapped: Vec<(usize, usize, Figures)> = Vec::new();
        for r in dep_rows {
            if let (Some(&from), Some(&to)) = (
                service_index_by_key.get(r.from_entity_key.as_str()),
                service_index_by_key.get(r.to_entity_key.as_str()),
            ) {
                if from != to {
                    mapped.push((from, to, figures_of(r, Some(counted_since))));
                }
            }
        }
        mapped.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        infra_deps = mapped
            .into_iter()
            .map(|(from, to, (call_count, error_count, avg_duration_ms))| {
                json!({
                    "from": from,
                    "to": to,
                    "callCount": call_count,
                    "errorCount": error_count,
                    "avgDurationMs": avg_duration_ms,
                })
            })
            .collect();
    }

    (placements, infra_deps, dependency_truncation)
}

/// Evaluates `POST /telemetry/topology/infrastructure/collection` over in-memory items.
pub fn evaluate_collection_page(
    items: &[TopologyInventoryItemRecord],
    project_id: &str,
    req: &TopologyCollectionRequest,
    generated_at: DateTime<Utc>,
) -> Value {
    let mut matching: Vec<&TopologyInventoryItemRecord> = items
        .iter()
        .filter(|i| {
            i.project_id == project_id
                && !i.is_archived
                && i.entity_type == req.entity_type
                && (req.include_inactive || is_entity_active(i, req.range_start))
                && matches_name_terms(i.display_name.as_deref(), &req.name_terms)
        })
        .collect();
    let total = matching.len();
    matching.sort_by(|a, b| {
        let an = a.display_name.as_deref().unwrap_or("");
        let bn = b.display_name.as_deref().unwrap_or("");
        an.cmp(bn).then_with(|| a.entity_key.cmp(&b.entity_key))
    });

    let after_cursor: Vec<&TopologyInventoryItemRecord> = match &req.cursor {
        Some(cursor) => matching
            .into_iter()
            .filter(|i| {
                let name = i.display_name.as_deref().unwrap_or("");
                name > cursor.name.as_str()
                    || (name == cursor.name.as_str() && i.entity_key.as_str() > cursor.key.as_str())
            })
            .collect(),
        None => matching,
    };

    let has_more = after_cursor.len() > req.limit;
    let page_slice = if has_more {
        &after_cursor[..req.limit]
    } else {
        &after_cursor[..]
    };
    let items_json: Vec<Value> = page_slice
        .iter()
        .map(|i| Value::Object(lean_entity_json(i)))
        .collect();
    let next_cursor = if has_more {
        page_slice.last().map(|last| {
            json!({
                "name": last.display_name.as_deref().unwrap_or(""),
                "key": last.entity_key,
            })
        })
    } else {
        None
    };

    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(req.range_start),
        "generatedAt": iso_ms(generated_at),
        "entityType": req.entity_type,
        "total": total,
        "items": items_json,
        "nextCursor": next_cursor,
    })
}

/// Evaluates `POST /telemetry/topology/infrastructure/collection-search` over in-memory items.
pub fn evaluate_collection_search(
    items: &[TopologyInventoryItemRecord],
    project_id: &str,
    req: &TopologyCollectionSearchRequest,
    generated_at: DateTime<Utc>,
) -> Value {
    let mut matches = Vec::new();
    for entry in &req.types {
        let count = items
            .iter()
            .filter(|i| {
                i.project_id == project_id
                    && !i.is_archived
                    && i.entity_type == entry.entity_type
                    && (req.include_inactive || is_entity_active(i, req.range_start))
                    && matches_name_terms(i.display_name.as_deref(), &entry.name_terms)
            })
            .count();
        if count > 0 {
            matches.push(json!({
                "entityType": entry.entity_type,
                "count": count,
            }));
        }
    }
    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(req.range_start),
        "generatedAt": iso_ms(generated_at),
        "matches": matches,
    })
}

pub(super) struct ClassifiedConnection<'a> {
    pub(super) relationship_type: &'a str,
    pub(super) direction: &'static str,
    pub(super) other_key: &'a str,
    pub(super) other_known: bool,
    pub(super) other_id: Option<&'a str>,
    pub(super) other_name: Option<&'a str>,
    pub(super) other_type: Option<&'a str>,
    pub(super) call_count: Option<i64>,
    pub(super) error_count: Option<i64>,
    pub(super) avg_duration_ms: Option<i64>,
    pub(super) last_seen_at: Option<i64>,
    pub(super) label: &'a str,
}

pub(super) enum EntitySectionWindow {
    Top,
    Page(TopologyConnectionsPage),
}

pub(super) fn cmp_scan_order(
    a: &TopologyInventoryRelationshipRecord,
    b: &TopologyInventoryRelationshipRecord,
) -> Ordering {
    // Postgres `ORDER BY "lastSeenAt" DESC, "_id" ASC`: DESC puts NULLS FIRST.
    a.last_seen_at
        .is_some()
        .cmp(&b.last_seen_at.is_some())
        .then_with(|| b.last_seen_at.cmp(&a.last_seen_at))
        .then_with(|| a.id.cmp(&b.id))
}

pub(super) fn evaluate_entity_core(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    target: &TopologyEntityTarget,
    range_start: Option<DateTime<Utc>>,
    window: EntitySectionWindow,
    generated_at: DateTime<Utc>,
) -> (Option<Value>, Value, bool) {
    let all_time = range_start.is_none();
    let counted_since = range_start.map(|_| calls_counted_since(generated_at));

    // Find entity (matching entityStatement ordering).
    let mut entity_candidates: Vec<&TopologyInventoryItemRecord> = items
        .iter()
        .filter(|i| {
            i.project_id == project_id
                && i.entity_key == target.entity_key
                && (all_time || !i.is_archived)
        })
        .collect();
    if entity_candidates.is_empty() {
        return (None, empty_sections_json(), false);
    }
    entity_candidates.sort_by(|a, b| {
        let a_match = target
            .entity_type
            .as_deref()
            .is_some_and(|t| a.entity_type == t);
        let b_match = target
            .entity_type
            .as_deref()
            .is_some_and(|t| b.entity_type == t);
        b_match
            .cmp(&a_match)
            .then_with(|| {
                if all_time {
                    a.is_archived.cmp(&b.is_archived)
                } else {
                    Ordering::Equal
                }
            })
            .then_with(|| a.created_at.cmp(&b.created_at))
            .then_with(|| b.id.cmp(&a.id))
    });
    let Some(&entity) = entity_candidates.first() else {
        return (None, empty_sections_json(), false);
    };

    let mut entity_obj = lean_entity_json(entity);
    entity_obj.insert("id".to_string(), Value::String(entity.id.clone()));
    entity_obj.insert(
        "firstSeenAt".to_string(),
        match entity.first_seen_at {
            Some(ts) => json!(ts.timestamp_millis()),
            None => Value::Null,
        },
    );
    entity_obj.insert(
        "resourceType".to_string(),
        match &entity.resource_type {
            Some(rt) => Value::String(rt.clone()),
            None => Value::Null,
        },
    );
    entity_obj.insert(
        "resourceId".to_string(),
        match &entity.resource_id {
            Some(rid) => Value::String(rid.clone()),
            None => Value::Null,
        },
    );
    entity_obj.insert(
        "identifyingAttributes".to_string(),
        match &entity.identifying_attributes {
            Some(map) => Value::Object(map.clone()),
            None => Value::Null,
        },
    );
    entity_obj.insert(
        "descriptiveAttributes".to_string(),
        match &entity.descriptive_attributes {
            Some(map) => Value::Object(map.clone()),
            None => Value::Null,
        },
    );

    let scan_limit = ENTITY_CONNECTION_SCAN_LIMIT + 1;
    let in_scope = |r: &&TopologyInventoryRelationshipRecord| -> bool {
        if r.project_id != project_id {
            return false;
        }
        match range_start {
            Some(start) => r.last_seen_at.is_some_and(|ts| ts >= start),
            None => true,
        }
    };

    let mut scan_out: Vec<&TopologyInventoryRelationshipRecord> = relationships
        .iter()
        .filter(|r| in_scope(r) && r.from_entity_key == entity.entity_key)
        .collect();
    scan_out.sort_by(|a, b| cmp_scan_order(a, b));
    if scan_out.len() > scan_limit {
        scan_out.truncate(scan_limit);
    }

    let remaining_scan = scan_limit.saturating_sub(scan_out.len());
    let mut scan_in: Vec<&TopologyInventoryRelationshipRecord> = relationships
        .iter()
        .filter(|r| {
            in_scope(r)
                && r.to_entity_key == entity.entity_key
                && r.from_entity_key != entity.entity_key
        })
        .collect();
    scan_in.sort_by(|a, b| cmp_scan_order(a, b));
    if scan_in.len() > remaining_scan {
        scan_in.truncate(remaining_scan);
    }

    let scanned = scan_out.len() + scan_in.len();
    let is_scan_limited = scanned > ENTITY_CONNECTION_SCAN_LIMIT;

    // Build `others` winner lookup for the keys in `scan`.
    let mut other_keys: HashSet<&str> = HashSet::new();
    for r in &scan_out {
        other_keys.insert(r.to_entity_key.as_str());
    }
    for r in &scan_in {
        other_keys.insert(r.from_entity_key.as_str());
    }
    let mut others: HashMap<&str, &TopologyInventoryItemRecord> = HashMap::new();
    for item in items {
        if item.project_id != project_id
            || (!all_time && item.is_archived)
            || !other_keys.contains(item.entity_key.as_str())
        {
            continue;
        }
        others
            .entry(item.entity_key.as_str())
            .and_modify(|cur| {
                let better = if all_time && item.is_archived != cur.is_archived {
                    !item.is_archived
                } else {
                    item.created_at < cur.created_at
                        || (item.created_at == cur.created_at && item.id > cur.id)
                };
                if better {
                    *cur = item;
                }
            })
            .or_insert(item);
    }

    let is_service = entity.entity_type == ENTITY_TYPE_SERVICE;
    let classify = |r: &TopologyInventoryRelationshipRecord,
                    direction: &'static str|
     -> TopologyConnectionSection {
        if r.relationship_type == REL_DEPENDS_ON && direction == "out" {
            TopologyConnectionSection::Calls
        } else if r.relationship_type == REL_DEPENDS_ON {
            TopologyConnectionSection::CalledBy
        } else if direction == "out"
            && is_service
            && is_placement_relationship_type(&r.relationship_type)
        {
            TopologyConnectionSection::RunsOn
        } else {
            TopologyConnectionSection::Related
        }
    };

    let mut by_section: HashMap<TopologyConnectionSection, Vec<ClassifiedConnection<'_>>> =
        HashMap::new();
    for section in TopologyConnectionSection::ALL {
        by_section.insert(section, Vec::new());
    }

    for (r, direction, other_key) in scan_out
        .into_iter()
        .map(|r| (r, "out", r.to_entity_key.as_str()))
        .chain(
            scan_in
                .into_iter()
                .map(|r| (r, "in", r.from_entity_key.as_str())),
        )
    {
        let other = others.get(other_key).copied();
        let other_known = other.is_some();
        let other_name = other.and_then(|o| o.display_name.as_deref());
        let label = match other_name {
            Some(name) if !name.is_empty() => name,
            _ if other_known => UNNAMED_RESOURCE_LABEL,
            _ => UNDISCOVERED_RESOURCE_LABEL,
        };
        let section = classify(r, direction);
        let (call_count, error_count, avg_duration_ms) = figures_of(r, counted_since);
        if let Some(bucket) = by_section.get_mut(&section) {
            bucket.push(ClassifiedConnection {
                relationship_type: r.relationship_type.as_str(),
                direction,
                other_key,
                other_known,
                other_id: other.map(|o| o.id.as_str()),
                other_name,
                other_type: other.map(|o| o.entity_type.as_str()),
                call_count,
                error_count,
                avg_duration_ms,
                last_seen_at: r.last_seen_at.map(|ts| ts.timestamp_millis()),
                label,
            });
        }
    }

    let sections_obj = build_entity_sections_json(by_section, window, all_time);

    (
        Some(Value::Object(entity_obj)),
        Value::Object(sections_obj),
        is_scan_limited,
    )
}

fn build_entity_sections_json(
    mut by_section: HashMap<TopologyConnectionSection, Vec<ClassifiedConnection<'_>>>,
    window: EntitySectionWindow,
    all_time: bool,
) -> Map<String, Value> {
    let mut sections_obj = Map::new();
    for section in TopologyConnectionSection::ALL {
        let mut bucket = by_section.remove(&section).unwrap_or_default();
        bucket.sort_by(|a, b| {
            let primary = match section {
                TopologyConnectionSection::Calls | TopologyConnectionSection::CalledBy => {
                    // callCount DESC NULLS LAST
                    b.call_count
                        .is_some()
                        .cmp(&a.call_count.is_some())
                        .then_with(|| b.call_count.cmp(&a.call_count))
                }
                TopologyConnectionSection::RunsOn | TopologyConnectionSection::Related => {
                    // otherKnown DESC
                    b.other_known.cmp(&a.other_known)
                }
            };
            primary
                .then_with(|| a.label.cmp(b.label))
                .then_with(|| a.other_key.cmp(b.other_key))
                .then_with(|| a.relationship_type.cmp(b.relationship_type))
                .then_with(|| a.direction.cmp(b.direction))
        });

        let total = bucket.len();
        let unknown_total = bucket.iter().filter(|c| !c.other_known).count();
        let (offset, slice): (usize, &[ClassifiedConnection<'_>]) = match window {
            EntitySectionWindow::Top => {
                let cap = section.default_rows().min(total);
                (0, &bucket[..cap])
            }
            EntitySectionWindow::Page(page) => {
                if page.section == section && page.offset < total {
                    let end = (page.offset + page.limit).min(total);
                    (page.offset, &bucket[page.offset..end])
                } else {
                    (page.offset, &[])
                }
            }
        };

        let rows: Vec<Value> = slice
            .iter()
            .map(|c| {
                let mut row = Map::new();
                row.insert(
                    "relationshipType".to_string(),
                    Value::String(c.relationship_type.to_string()),
                );
                row.insert(
                    "direction".to_string(),
                    Value::String(c.direction.to_string()),
                );
                row.insert(
                    "otherKey".to_string(),
                    Value::String(c.other_key.to_string()),
                );
                row.insert("otherKnown".to_string(), Value::Bool(c.other_known));
                if all_time {
                    row.insert(
                        "otherId".to_string(),
                        match c.other_id {
                            Some(id) => Value::String(id.to_string()),
                            None => Value::Null,
                        },
                    );
                }
                row.insert(
                    "otherName".to_string(),
                    match c.other_name {
                        Some(n) => Value::String(n.to_string()),
                        None => Value::Null,
                    },
                );
                row.insert(
                    "otherType".to_string(),
                    match c.other_type {
                        Some(t) => Value::String(t.to_string()),
                        None => Value::Null,
                    },
                );
                row.insert("callCount".to_string(), json!(c.call_count));
                row.insert("errorCount".to_string(), json!(c.error_count));
                row.insert("avgDurationMs".to_string(), json!(c.avg_duration_ms));
                row.insert("lastSeenAt".to_string(), json!(c.last_seen_at));
                Value::Object(row)
            })
            .collect();

        let reached = offset + rows.len();
        let next_offset = if !rows.is_empty() && reached < total {
            json!(reached)
        } else {
            Value::Null
        };

        sections_obj.insert(
            section.as_str().to_string(),
            json!({
                "total": total,
                "unknownTotal": unknown_total,
                "rows": rows,
                "nextOffset": next_offset,
            }),
        );
    }
    sections_obj
}

/// Evaluates `POST /telemetry/topology/entity` over in-memory inventory slices.
pub fn evaluate_entity(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    req: &TopologyEntityRequest,
    generated_at: DateTime<Utc>,
) -> Value {
    let (entity, sections, is_scan_limited) = evaluate_entity_core(
        items,
        relationships,
        project_id,
        &req.target,
        Some(req.range_start),
        EntitySectionWindow::Top,
        generated_at,
    );
    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(req.range_start),
        "generatedAt": iso_ms(generated_at),
        "entity": entity,
        "sections": sections,
        "isScanLimited": is_scan_limited,
    })
}

/// Evaluates `POST /telemetry/topology/entity/connections` over in-memory inventory slices.
pub fn evaluate_entity_connections(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    req: &TopologyEntityConnectionsRequest,
    generated_at: DateTime<Utc>,
) -> Value {
    let (_, sections, is_scan_limited) = evaluate_entity_core(
        items,
        relationships,
        project_id,
        &req.target,
        Some(req.range_start),
        EntitySectionWindow::Page(req.page),
        generated_at,
    );
    let connections = sections
        .get(req.page.section.as_str())
        .cloned()
        .unwrap_or_else(
            || json!({ "total": 0, "unknownTotal": 0, "rows": [], "nextOffset": null }),
        );
    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "rangeStart": iso_ms(req.range_start),
        "generatedAt": iso_ms(generated_at),
        "section": req.page.section.as_str(),
        "connections": connections,
        "isScanLimited": is_scan_limited,
    })
}

/// Evaluates `POST /telemetry/topology/entity/all-time` over in-memory inventory slices.
pub fn evaluate_entity_all_time(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    req: &TopologyEntityAllTimeRequest,
    generated_at: DateTime<Utc>,
) -> Value {
    let (entity, sections, is_scan_limited) = evaluate_entity_core(
        items,
        relationships,
        project_id,
        req,
        None,
        EntitySectionWindow::Top,
        generated_at,
    );
    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "generatedAt": iso_ms(generated_at),
        "entity": entity,
        "sections": sections,
        "isScanLimited": is_scan_limited,
    })
}

/// Evaluates `POST /telemetry/topology/entity/all-time/connections` over in-memory inventory slices.
pub fn evaluate_entity_all_time_connections(
    items: &[TopologyInventoryItemRecord],
    relationships: &[TopologyInventoryRelationshipRecord],
    project_id: &str,
    req: &TopologyEntityAllTimeConnectionsRequest,
    generated_at: DateTime<Utc>,
) -> Value {
    let (_, sections, is_scan_limited) = evaluate_entity_core(
        items,
        relationships,
        project_id,
        &req.target,
        None,
        EntitySectionWindow::Page(req.page),
        generated_at,
    );
    let connections = sections
        .get(req.page.section.as_str())
        .cloned()
        .unwrap_or_else(
            || json!({ "total": 0, "unknownTotal": 0, "rows": [], "nextOffset": null }),
        );
    json!({
        "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
        "generatedAt": iso_ms(generated_at),
        "section": req.page.section.as_str(),
        "connections": connections,
        "isScanLimited": is_scan_limited,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_item(
        id: &str,
        project_id: &str,
        key: &str,
        entity_type: &str,
        name: &str,
        archived: bool,
        now: DateTime<Utc>,
    ) -> TopologyInventoryItemRecord {
        TopologyInventoryItemRecord {
            id: id.into(),
            project_id: project_id.into(),
            entity_key: key.into(),
            entity_type: entity_type.into(),
            display_name: Some(name.into()),
            source: "discovered".into(),
            first_seen_at: Some(now - chrono::Duration::hours(2)),
            last_seen_at: Some(now),
            resource_type: Some("Service".into()),
            resource_id: Some(id.into()),
            identifying_attributes: None,
            descriptive_attributes: None,
            is_archived: archived,
            created_at: now - chrono::Duration::hours(2),
        }
    }

    #[test]
    fn in_memory_topology_evaluator_covers_service_map_infra_collections_and_entity_drawers() {
        let now = Utc::now();
        let range_start = now - chrono::Duration::hours(24);
        let pid = "proj-eval";
        let mut items = vec![
            mk_item("i1", pid, "svc:api", "service", "api", false, now),
            mk_item("i2", pid, "svc:worker", "service", "worker", false, now),
            mk_item("i3", pid, "db:pg", "database", "orders-pg", false, now),
            mk_item("i4", pid, "k8s:cl", "k8s.cluster", "prod", false, now),
            mk_item("i5", pid, "k8s:n1", "k8s.node", "node-1", false, now),
            mk_item("i6", pid, "k8s:p1", "k8s.pod", "api-pod", false, now),
            // Duplicate key with archived record to exercise all-time tie-breaking
            mk_item("i7", pid, "svc:api", "service", "api-old", true, now),
            mk_item("i8", pid, "s3:b1", "s3.bucket", "audit-logs", false, now),
            mk_item("i9", pid, "s3:b2", "s3.bucket", "billing-logs", false, now),
        ];
        // Inactive item
        let mut old_bucket = mk_item("i10", pid, "s3:b3", "s3.bucket", "old-logs", false, now);
        old_bucket.last_seen_at = Some(now - chrono::Duration::days(10));
        items.push(old_bucket);

        let rels = vec![
            TopologyInventoryRelationshipRecord {
                id: "r1".into(),
                project_id: pid.into(),
                from_entity_key: "svc:api".into(),
                to_entity_key: "svc:worker".into(),
                relationship_type: "depends-on".into(),
                call_count: Some(50),
                error_count: Some(1),
                avg_duration_ms: Some(12),
                last_seen_at: Some(now),
                created_at: now,
            },
            TopologyInventoryRelationshipRecord {
                id: "r2".into(),
                project_id: pid.into(),
                from_entity_key: "svc:api".into(),
                to_entity_key: "db:pg".into(),
                relationship_type: "depends-on".into(),
                call_count: Some(10),
                error_count: Some(0),
                avg_duration_ms: Some(3),
                last_seen_at: Some(now),
                created_at: now,
            },
            TopologyInventoryRelationshipRecord {
                id: "r3".into(),
                project_id: pid.into(),
                from_entity_key: "svc:api".into(),
                to_entity_key: "k8s:p1".into(),
                relationship_type: "runs-on".into(),
                call_count: None,
                error_count: None,
                avg_duration_ms: None,
                last_seen_at: Some(now),
                created_at: now,
            },
            TopologyInventoryRelationshipRecord {
                id: "r4".into(),
                project_id: pid.into(),
                from_entity_key: "k8s:p1".into(),
                to_entity_key: "k8s:n1".into(),
                relationship_type: "runs-on".into(),
                call_count: None,
                error_count: None,
                avg_duration_ms: None,
                last_seen_at: Some(now),
                created_at: now,
            },
            TopologyInventoryRelationshipRecord {
                id: "r5".into(),
                project_id: pid.into(),
                from_entity_key: "k8s:n1".into(),
                to_entity_key: "k8s:cl".into(),
                relationship_type: "part-of".into(),
                call_count: None,
                error_count: None,
                avg_duration_ms: None,
                last_seen_at: Some(now),
                created_at: now,
            },
        ];

        let sm = evaluate_service_map(&items, &rels, pid, range_start, now);
        assert!(sm["entities"].as_array().is_some_and(|a| a.len() >= 2));

        let infra = evaluate_infrastructure(&items, &rels, pid, range_start, now);
        assert!(infra["nodes"].as_array().is_some_and(|a| !a.is_empty()));

        let page1 = evaluate_collection_page(
            &items,
            pid,
            &TopologyCollectionRequest {
                range_start,
                entity_type: "s3.bucket".into(),
                include_inactive: false,
                name_terms: vec!["logs".into()],
                cursor: None,
                limit: 1,
            },
            now,
        );
        assert_eq!(page1["items"].as_array().map(Vec::len), Some(1));
        assert!(page1["nextCursor"].is_object());
        let page2 = evaluate_collection_page(
            &items,
            pid,
            &TopologyCollectionRequest {
                range_start,
                entity_type: "s3.bucket".into(),
                include_inactive: false,
                name_terms: vec!["logs".into()],
                cursor: Some(TopologyCollectionCursor {
                    name: page1["nextCursor"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    key: page1["nextCursor"]["key"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                }),
                limit: 1,
            },
            now,
        );
        assert_eq!(page2["items"].as_array().map(Vec::len), Some(1));

        let search = evaluate_collection_search(
            &items,
            pid,
            &TopologyCollectionSearchRequest {
                range_start,
                include_inactive: true,
                types: vec![TopologyCollectionSearchType {
                    entity_type: "s3.bucket".into(),
                    name_terms: vec!["logs".into()],
                }],
            },
            now,
        );
        assert_eq!(search["matches"][0]["entityType"], json!("s3.bucket"));
        assert_eq!(search["matches"][0]["count"], json!(3));

        let target = TopologyEntityTarget {
            entity_key: "svc:api".into(),
            entity_type: Some("service".into()),
        };
        let ent = evaluate_entity(
            &items,
            &rels,
            pid,
            &TopologyEntityRequest {
                range_start,
                target: target.clone(),
            },
            now,
        );
        assert_eq!(ent["entity"]["key"], json!("svc:api"));

        let missing = evaluate_entity(
            &items,
            &rels,
            pid,
            &TopologyEntityRequest {
                range_start,
                target: TopologyEntityTarget {
                    entity_key: "svc:missing".into(),
                    entity_type: None,
                },
            },
            now,
        );
        assert!(missing["entity"].is_null());

        for section in TopologyConnectionSection::ALL {
            let ranged = evaluate_entity_connections(
                &items,
                &rels,
                pid,
                &TopologyEntityConnectionsRequest {
                    range_start,
                    target: target.clone(),
                    page: TopologyConnectionsPage {
                        section,
                        offset: 0,
                        limit: 10,
                    },
                },
                now,
            );
            assert_eq!(ranged["section"], json!(section.as_str()));

            let all_time_c = evaluate_entity_all_time_connections(
                &items,
                &rels,
                pid,
                &TopologyEntityAllTimeConnectionsRequest {
                    target: target.clone(),
                    page: TopologyConnectionsPage {
                        section,
                        offset: 0,
                        limit: 10,
                    },
                },
                now,
            );
            assert_eq!(all_time_c["section"], json!(section.as_str()));
        }

        let all_time = evaluate_entity_all_time(&items, &rels, pid, &target, now);
        assert_eq!(all_time["entity"]["id"], json!("i1"));

        // Duplicate keys (archived vs live winner), inactive parent container, undiscovered
        // callee & unnamed neighbor, and all 4 connection sections (Calls/CalledBy/RunsOn/Related)
        let mut rich_items = items.clone();
        rich_items.push(TopologyInventoryItemRecord {
            id: "i-dup-archived".into(),
            project_id: pid.into(),
            entity_key: "svc:api".into(),
            entity_type: "service".into(),
            display_name: Some("Archived API".into()),
            source: "otel".into(),
            is_archived: true,
            first_seen_at: Some(now - chrono::Duration::days(3)),
            last_seen_at: Some(now - chrono::Duration::days(2)),
            created_at: now - chrono::Duration::days(3),
            resource_type: Some("Service".into()),
            resource_id: Some("r-1".into()),
            identifying_attributes: Some(Map::from_iter([("k".into(), json!("v"))])),
            descriptive_attributes: Some(Map::from_iter([("d".into(), json!("v"))])),
        });
        rich_items.push(TopologyInventoryItemRecord {
            id: "i-unnamed".into(),
            project_id: pid.into(),
            entity_key: "svc:unnamed".into(),
            entity_type: "service".into(),
            display_name: None,
            source: "otel".into(),
            is_archived: false,
            first_seen_at: Some(now - chrono::Duration::hours(1)),
            last_seen_at: Some(now),
            created_at: now - chrono::Duration::hours(1),
            resource_type: None,
            resource_id: None,
            identifying_attributes: None,
            descriptive_attributes: None,
        });
        // Inactive node parent + active cluster parent to cover inactive-parent fallback in evaluate_infrastructure
        rich_items.push(TopologyInventoryItemRecord {
            id: "i-node-old".into(),
            project_id: pid.into(),
            entity_key: "node:old".into(),
            entity_type: "k8s.node".into(),
            display_name: Some("old-node".into()),
            source: "k8s".into(),
            is_archived: false,
            first_seen_at: Some(now - chrono::Duration::days(10)),
            last_seen_at: Some(now - chrono::Duration::days(5)),
            created_at: now - chrono::Duration::days(10),
            resource_type: None,
            resource_id: None,
            identifying_attributes: None,
            descriptive_attributes: None,
        });
        let mut rich_rels = rels.clone();
        rich_rels.push(TopologyInventoryRelationshipRecord {
            id: "r-unnamed".into(),
            project_id: pid.into(),
            from_entity_key: "svc:unnamed".into(),
            to_entity_key: "svc:api".into(),
            relationship_type: REL_DEPENDS_ON.into(),
            call_count: Some(5),
            error_count: Some(0),
            avg_duration_ms: Some(2),
            last_seen_at: Some(now),
            created_at: now,
        });
        rich_rels.push(TopologyInventoryRelationshipRecord {
            id: "r-undisc".into(),
            project_id: pid.into(),
            from_entity_key: "svc:api".into(),
            to_entity_key: "ext:ghost".into(),
            relationship_type: REL_DEPENDS_ON.into(),
            call_count: Some(1),
            error_count: Some(1),
            avg_duration_ms: Some(9),
            last_seen_at: Some(now),
            created_at: now,
        });
        rich_rels.push(TopologyInventoryRelationshipRecord {
            id: "r-related".into(),
            project_id: pid.into(),
            from_entity_key: "svc:api".into(),
            to_entity_key: "cluster:prod".into(),
            relationship_type: "part-of".into(),
            call_count: None,
            error_count: None,
            avg_duration_ms: None,
            last_seen_at: Some(now),
            created_at: now,
        });
        rich_rels.push(TopologyInventoryRelationshipRecord {
            id: "r-pod-oldnode".into(),
            project_id: pid.into(),
            from_entity_key: "pod:api-1".into(),
            to_entity_key: "node:old".into(),
            relationship_type: "runs-on".into(),
            call_count: None,
            error_count: None,
            avg_duration_ms: None,
            last_seen_at: Some(now),
            created_at: now,
        });

        let rich_infra = evaluate_infrastructure(&rich_items, &rich_rels, pid, range_start, now);
        assert!(rich_infra["nodes"]
            .as_array()
            .is_some_and(|a| !a.is_empty()));
        assert!(rich_infra["placements"]
            .as_array()
            .is_some_and(|a| !a.is_empty()));

        let rich_ent = evaluate_entity(
            &rich_items,
            &rich_rels,
            pid,
            &TopologyEntityRequest {
                range_start,
                target: target.clone(),
            },
            now,
        );
        assert!(
            rich_ent["sections"]["calls"]["unknownTotal"]
                .as_u64()
                .unwrap_or(0)
                >= 1
        );
        assert!(
            rich_ent["sections"]["calledBy"]["total"]
                .as_u64()
                .unwrap_or(0)
                >= 1
        );
        assert!(
            rich_ent["sections"]["runsOn"]["total"]
                .as_u64()
                .unwrap_or(0)
                >= 1
        );
        assert!(
            rich_ent["sections"]["related"]["total"]
                .as_u64()
                .unwrap_or(0)
                >= 1
        );
    }
}
