//! Analytics query rewrites matching Node's `ResourceEntityFilter` and
//! `SecurityWatchlistQueryBinder` (`#14251`):
//! - `rewrite_resource_entity_filters`: consumes client-sent `resourceFilters` and
//!   `excludedResourceFilters` on Log/Span reads, resolves PostgreSQL resource IDs to
//!   canonical entity keys & resource attributes, and writes `resourceEntityScopes`.
//! - `bind_security_watchlists`: authorizes and loads `SecurityWatchlist` /
//!   `SecurityWatchlistItem` rows from PostgreSQL and rewrites `OnWatchlist` /
//!   `NotOnWatchlist` operators on `SecurityEventItemV1` into server-bound
//!   `__BoundWatchlist` predicates.

use crate::audit_log_access::interaction_props_for_caller;
use crate::scope::CallerContext;
use crate::AnalyticsApiError;
use ou_config::each_once;
use ou_databases::endpoint::parse_endpoint as parse_database_endpoint;
use ou_db_ch::{
    compute_entity_key, key_for_host, key_for_k8s_cluster, ParamOptions, Statement,
    BOUND_WATCHLIST_OP_TYPE,
};
use ou_db_pg::{DatabaseRequestType, RbacEngine};
use ou_schema_ir::find_pg_table;
use ou_security::sigma::watchlists::{split_values, IP_ADDRESS};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

/// Client-sent query key holding resource facet selections (`ResourceEntityFilter.QUERY_FILTER_KEY`).
pub const RESOURCE_FILTERS_KEY: &str = "resourceFilters";
/// Client-sent query key holding excluded resource facet selections.
pub const EXCLUDED_RESOURCE_FILTERS_KEY: &str = "excludedResourceFilters";
/// Compiled scope key consumed by `ou_db_ch::StatementGenerator`.
pub const RESOURCE_ENTITY_SCOPES_KEY: &str = "resourceEntityScopes";

/// Maximum URL parameter bytes allowed across all watchlists in a single search
/// (`MAX_WATCHLIST_SEARCH_PARAMETER_BYTES` = 900 KiB - 64 KiB).
pub const MAX_WATCHLIST_SEARCH_PARAMETER_BYTES: usize = (900 - 64) * 1024;

// ============================================================================
// 1. ResourceEntityFilter (`resourceFilters` -> `resourceEntityScopes`)
// ============================================================================

/// Known resource facet keys accepted inside `resourceFilters` / `excludedResourceFilters`.
const KNOWN_RESOURCE_FACET_KEYS: &[&str] = &[
    "serviceId",
    "hostId",
    "dockerHostId",
    "podmanHostId",
    "kubernetesClusterId",
    "dockerSwarmClusterId",
    "proxmoxClusterId",
    "openStackCloudId",
    "vmwareVCenterId",
    "xcpNgPoolId",
    "cephClusterId",
    "storageArrayId",
    "serverlessFunctionId",
    "iotFleetId",
    "databaseServerId",
    "cloudResourceId",
    "rumApplicationId",
    "monitorId",
    "networkDeviceId",
];

fn key_for_single_attr(
    project_id: &str,
    entity_type: &str,
    attr_key: &str,
    identifier: &str,
) -> String {
    let mut attrs = BTreeMap::new();
    attrs.insert(attr_key, identifier);
    compute_entity_key(project_id, entity_type, &attrs)
}

fn key_for_docker_swarm_cluster(project_id: &str, name: &str) -> String {
    key_for_single_attr(
        project_id,
        "docker.swarm.cluster",
        "docker.swarm.cluster.name",
        name,
    )
}

fn key_for_proxmox_cluster(project_id: &str, name: &str) -> String {
    key_for_single_attr(project_id, "proxmox.cluster", "proxmox.cluster.name", name)
}

fn key_for_openstack_cloud(project_id: &str, name: &str) -> String {
    key_for_single_attr(project_id, "openstack.cloud", "openstack.cloud.name", name)
}

fn key_for_vmware_vcenter(project_id: &str, name: &str) -> String {
    key_for_single_attr(project_id, "vmware.vcenter", "vmware.vcenter.name", name)
}

fn key_for_xcp_ng_pool(project_id: &str, pool_id: &str) -> String {
    key_for_single_attr(project_id, "xcp_ng.pool", "xcp_ng.pool.id", pool_id)
}

fn key_for_ceph_cluster(project_id: &str, name: &str) -> String {
    key_for_single_attr(project_id, "ceph.cluster", "ceph.cluster.name", name)
}

fn key_for_storage_array(project_id: &str, name: &str) -> String {
    key_for_single_attr(project_id, "storage.array", "storage.array.name", name)
}

fn key_for_database_server_row(project_id: &str, row_id: &str) -> String {
    key_for_single_attr(
        project_id,
        "database.server",
        "oneuptime.database.server.id",
        row_id,
    )
}

/// `keyForDatabaseEndpoint` of a stored endpoint (`host:port@cluster`), read with its row's
/// engine as Node read it (`parseDatabaseEndpointString`): the key ingest stamps on each
/// call a service makes to that database. None for a value that is no endpoint.
fn key_for_database_endpoint(
    project_id: &str,
    endpoint: &str,
    db_system: Option<&str>,
) -> Option<String> {
    let endpoint = parse_database_endpoint(endpoint, db_system.unwrap_or(""), None, None)?;
    let port = endpoint.port.map(|port| port.to_string());
    let mut attrs = BTreeMap::new();
    attrs.insert("server.address", endpoint.host.as_str());
    if let Some(port) = port.as_deref() {
        attrs.insert("server.port", port);
    }
    if let Some(cluster) = endpoint
        .kubernetes_cluster_name
        .as_deref()
        .map(str::trim)
        .filter(|cluster| !cluster.is_empty())
    {
        attrs.insert("k8s.cluster.name", cluster);
    }
    Some(compute_entity_key(project_id, "database.server", &attrs))
}

struct SimpleFacetSpec {
    pg_table: &'static str,
    pg_column: &'static str,
    attribute_key: &'static str,
    entity_key_fn: Option<fn(&str, &str) -> String>,
}

fn simple_facet_spec(facet_key: &str) -> Option<SimpleFacetSpec> {
    Some(match facet_key {
        "hostId" => SimpleFacetSpec {
            pg_table: "Host",
            pg_column: "hostIdentifier",
            attribute_key: "resource.host.name",
            entity_key_fn: Some(key_for_host),
        },
        "dockerHostId" => SimpleFacetSpec {
            pg_table: "DockerHost",
            pg_column: "hostIdentifier",
            attribute_key: "resource.host.name",
            entity_key_fn: Some(key_for_host),
        },
        "podmanHostId" => SimpleFacetSpec {
            pg_table: "PodmanHost",
            pg_column: "hostIdentifier",
            attribute_key: "resource.host.name",
            entity_key_fn: Some(key_for_host),
        },
        "kubernetesClusterId" => SimpleFacetSpec {
            pg_table: "KubernetesCluster",
            pg_column: "clusterIdentifier",
            attribute_key: "resource.k8s.cluster.name",
            entity_key_fn: Some(key_for_k8s_cluster),
        },
        "dockerSwarmClusterId" => SimpleFacetSpec {
            pg_table: "DockerSwarmCluster",
            pg_column: "name",
            attribute_key: "resource.docker.swarm.cluster.name",
            entity_key_fn: Some(key_for_docker_swarm_cluster),
        },
        "proxmoxClusterId" => SimpleFacetSpec {
            pg_table: "ProxmoxCluster",
            pg_column: "name",
            attribute_key: "resource.proxmox.cluster.name",
            entity_key_fn: Some(key_for_proxmox_cluster),
        },
        "openStackCloudId" => SimpleFacetSpec {
            pg_table: "OpenStackCloud",
            pg_column: "name",
            attribute_key: "resource.openstack.cloud.name",
            entity_key_fn: Some(key_for_openstack_cloud),
        },
        "vmwareVCenterId" => SimpleFacetSpec {
            pg_table: "VMwareVCenter",
            pg_column: "name",
            attribute_key: "resource.vmware.vcenter.name",
            entity_key_fn: Some(key_for_vmware_vcenter),
        },
        "xcpNgPoolId" => SimpleFacetSpec {
            pg_table: "XcpNgPool",
            pg_column: "poolIdentifier",
            attribute_key: "resource.xcp_ng.pool.id",
            entity_key_fn: Some(key_for_xcp_ng_pool),
        },
        "cephClusterId" => SimpleFacetSpec {
            pg_table: "CephCluster",
            pg_column: "name",
            attribute_key: "resource.ceph.cluster.name",
            entity_key_fn: Some(key_for_ceph_cluster),
        },
        "storageArrayId" => SimpleFacetSpec {
            pg_table: "StorageArray",
            pg_column: "name",
            attribute_key: "resource.storage.array.name",
            entity_key_fn: Some(key_for_storage_array),
        },
        "serverlessFunctionId" => SimpleFacetSpec {
            pg_table: "ServerlessFunction",
            pg_column: "functionIdentifier",
            attribute_key: "resource.faas.name",
            entity_key_fn: None,
        },
        "iotFleetId" => SimpleFacetSpec {
            pg_table: "IoTFleet",
            pg_column: "name",
            attribute_key: "resource.iot.fleet.name",
            entity_key_fn: None,
        },
        _ => return None,
    })
}

/// Parses `{ "<facetKey>": ["uuid1", ...] }` selections into a clean map of valid IDs.
pub fn parse_resource_filter_selections(raw: Option<&Value>) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    let Some(obj) = raw.and_then(Value::as_object) else {
        return out;
    };
    for (facet_key, val) in obj {
        if !KNOWN_RESOURCE_FACET_KEYS.contains(&facet_key.as_str()) {
            continue;
        }
        let ids: Vec<String> = match val {
            Value::Array(arr) => arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect(),
            Value::String(s) if !s.trim().is_empty() => vec![s.trim().to_string()],
            _ => Vec::new(),
        };
        if !ids.is_empty() {
            out.insert(facet_key.clone(), each_once(ids));
        }
    }
    out
}

/// How rows name a resource that they are not filed under. A row is filed under one resource, its
/// service most often, and says on which host and in which cluster that ran, or which database
/// it called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NamedResource {
    pub(crate) id: String,
    /// Among the row's `entityKeys`.
    pub(crate) entity_keys: BTreeSet<String>,
    /// The value of the attribute that names a resource of its kind ([`naming_attribute`]).
    pub(crate) identifier: Option<String>,
}

/// The attribute that names a resource of the facet's kind.
pub(crate) fn naming_attribute(facet_key: &str) -> Option<&'static str> {
    simple_facet_spec(facet_key).map(|spec| spec.attribute_key)
}

/// Whether rows can name a resource of the facet's kind, and not only be filed under it.
pub(crate) fn is_named_in_rows(facet_key: &str) -> bool {
    facet_key == "databaseServerId" || naming_attribute(facet_key).is_some()
}

/// How rows name those of a kind of resources that have these IDs. The filter by a resource and
/// the number beside it in a sidebar both go by this.
pub(crate) async fn named_resources(
    pool: &PgPool,
    project_id: &str,
    facet_key: &str,
    ids: &[String],
) -> Result<Vec<NamedResource>, sqlx::Error> {
    let uuids: Vec<Uuid> = ids.iter().filter_map(|s| Uuid::parse_str(s).ok()).collect();
    let (Ok(project_uuid), false) = (Uuid::parse_str(project_id.trim()), uuids.is_empty()) else {
        return Ok(Vec::new());
    };
    if facet_key == "databaseServerId" {
        return named_database_servers(pool, project_id, project_uuid, &uuids).await;
    }
    let Some(spec) = simple_facet_spec(facet_key) else {
        return Ok(Vec::new());
    };
    let sql = format!(
        r#"SELECT _id, "{col}" AS ident FROM "{tbl}"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND _id = ANY($2)"#,
        col = spec.pg_column,
        tbl = spec.pg_table,
    );
    let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_uuid)
        .bind(&uuids)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, identifier)| {
            let identifier = identifier?.trim().to_string();
            let key = spec.entity_key_fn.map(|key| key(project_id, &identifier));
            (!identifier.is_empty()).then(|| NamedResource {
                id: id.to_string(),
                entity_keys: key.into_iter().collect(),
                identifier: Some(identifier),
            })
        })
        .collect())
}

fn extract_member_entity_keys(raw: &Value) -> Vec<String> {
    let is_entity_key = |s: &str| {
        let t = s.trim();
        t.len() == 16 && t.bytes().all(|b| b.is_ascii_hexdigit())
    };
    let mut keys = Vec::new();
    match raw {
        Value::Object(map) => {
            for k in map.keys() {
                if is_entity_key(k) {
                    keys.push(k.trim().to_lowercase());
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                if let Some(s) = item.as_str() {
                    if is_entity_key(s) {
                        keys.push(s.trim().to_lowercase());
                    }
                } else if let Some(k) = item
                    .as_object()
                    .and_then(|o| o.get("key"))
                    .and_then(Value::as_str)
                {
                    if is_entity_key(k) {
                        keys.push(k.trim().to_lowercase());
                    }
                }
            }
        }
        _ => {}
    }
    keys
}

/// A database server goes by its own key, by those of the endpoints it answers at, and by those
/// of its members.
async fn named_database_servers(
    pool: &PgPool,
    project_id: &str,
    project_uuid: Uuid,
    uuids: &[Uuid],
) -> Result<Vec<NamedResource>, sqlx::Error> {
    let servers: Vec<(Uuid, Option<String>, Option<Value>)> = sqlx::query_as(
        r#"SELECT _id, "dbSystem"::text, "memberEntityKeys"::jsonb
           FROM "DatabaseServer"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND _id = ANY($2)"#,
    )
    .bind(project_uuid)
    .bind(uuids)
    .fetch_all(pool)
    .await?;
    let endpoints: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "databaseServerId", endpoint::text
           FROM "DatabaseServerEndpoint"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "databaseServerId" = ANY($2)"#,
    )
    .bind(project_uuid)
    .bind(uuids)
    .fetch_all(pool)
    .await?;

    Ok(servers
        .into_iter()
        .map(|(server, system, members)| {
            let id = server.to_string();
            let mut entity_keys = BTreeSet::from([key_for_database_server_row(project_id, &id)]);
            entity_keys.extend(
                endpoints
                    .iter()
                    .filter(|(owner, _)| *owner == server)
                    .filter_map(|(_, endpoint)| {
                        let endpoint = endpoint.as_deref()?.trim();
                        key_for_database_endpoint(project_id, endpoint, system.as_deref())
                    }),
            );
            entity_keys.extend(members.iter().flat_map(extract_member_entity_keys));
            NamedResource {
                id,
                entity_keys,
                identifier: None,
            }
        })
        .collect())
}

async fn resolve_one_scope(
    pool: Option<&PgPool>,
    project_id: Option<&str>,
    facet_key: &str,
    ids: &[String],
    is_excluded: bool,
) -> Value {
    let named = match pool.zip(project_id) {
        Some((pool, project_id)) => named_resources(pool, project_id, facet_key, ids)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(
                    %error,
                    facet = facet_key,
                    "ResourceEntityFilter lookup failed; degrading to primaryEntityId only"
                );
                Vec::new()
            }),
        None => Vec::new(),
    };
    let entity_keys: BTreeSet<&String> = named.iter().flat_map(|one| &one.entity_keys).collect();
    let identifiers: Vec<&String> = named
        .iter()
        .filter_map(|one| one.identifier.as_ref())
        .collect();

    let mut scope = Map::new();
    scope.insert("entityIds".to_string(), json!(ids));
    if let Some(attribute) = naming_attribute(facet_key).filter(|_| !identifiers.is_empty()) {
        scope.insert("attributeKey".to_string(), json!(attribute));
        scope.insert("attributeValues".to_string(), json!(identifiers));
    }
    scope.insert("entityKeys".to_string(), json!(entity_keys));
    if is_excluded {
        scope.insert("isExcluded".to_string(), Value::Bool(true));
    }
    Value::Object(scope)
}

/// Resolves `resourceFilters` / `excludedResourceFilters` into `resourceEntityScopes`
/// JSON objects (`ResourceEntityFilter.resolveScopes`).
pub async fn resolve_resource_entity_scopes(
    raw_included: Option<&Value>,
    raw_excluded: Option<&Value>,
    pg_pool: Option<&PgPool>,
    project_id: Option<&str>,
) -> Vec<Value> {
    let mut scopes = Vec::new();
    let included = parse_resource_filter_selections(raw_included);
    for (facet_key, ids) in included {
        scopes.push(resolve_one_scope(pg_pool, project_id, &facet_key, &ids, false).await);
    }
    let excluded = parse_resource_filter_selections(raw_excluded);
    for (facet_key, ids) in excluded {
        scopes.push(resolve_one_scope(pg_pool, project_id, &facet_key, &ids, true).await);
    }
    scopes
}

/// Rewrites `query` in place for Log/Span reads (`ResourceEntityFilter.rewriteAnalyticsQuery`):
/// strips any client-supplied `resourceEntityScopes`, consumes `resourceFilters` and
/// `excludedResourceFilters`, resolves entity keys/attributes from PostgreSQL, and
/// attaches compiled `resourceEntityScopes`.
pub async fn rewrite_resource_entity_filters(
    query: &mut Map<String, Value>,
    pg_pool: Option<&PgPool>,
    project_id: Option<&str>,
) {
    let raw_inc = query.remove(RESOURCE_FILTERS_KEY);
    let raw_exc = query.remove(EXCLUDED_RESOURCE_FILTERS_KEY);
    // Never accept client-crafted resourceEntityScopes.
    query.remove(RESOURCE_ENTITY_SCOPES_KEY);

    if raw_inc.is_none() && raw_exc.is_none() {
        return;
    }

    let scopes =
        resolve_resource_entity_scopes(raw_inc.as_ref(), raw_exc.as_ref(), pg_pool, project_id)
            .await;
    if !scopes.is_empty() {
        query.insert(RESOURCE_ENTITY_SCOPES_KEY.to_string(), Value::Array(scopes));
    }
}

/// Appends resolved `resourceEntityScopes` onto a hand-written ClickHouse `Statement`
/// (`appendResourceScopeFilters` in `ResourceEntityFilter.ts`) for `/telemetry/*` routes.
pub fn append_resource_scopes_to_statement(stmt: &mut Statement, scopes: &[Value]) {
    for scope_val in scopes {
        let Some(scope) = scope_val.as_object() else {
            continue;
        };
        let is_excluded = scope
            .get("isExcluded")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let entity_ids: Vec<String> = scope
            .get("entityIds")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let entity_keys: Vec<String> = scope
            .get("entityKeys")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let attr_key = scope
            .get("attributeKey")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let attr_vals: Vec<String> = scope
            .get("attributeValues")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let mut branches: Vec<Statement> = Vec::new();
        if !entity_ids.is_empty() {
            let mut b = Statement::from_sql("primaryEntityId IN ");
            b.push_text_array_param(&entity_ids, ParamOptions::plain());
            branches.push(b);
        }
        if !entity_keys.is_empty() {
            let mut b = Statement::from_sql("hasAny(entityKeys, ");
            b.push_text_array_param(&entity_keys, ParamOptions::plain());
            b.push_sql(")");
            branches.push(b);
        }
        if let Some(ak) = attr_key {
            if !attr_vals.is_empty() {
                let mut b = Statement::from_sql("attributes[");
                b.push_text_param(ak, ParamOptions::plain());
                b.push_sql("] IN ");
                b.push_text_array_param(&attr_vals, ParamOptions::plain());
                branches.push(b);
            }
        }
        if branches.is_empty() {
            continue;
        }
        stmt.push_sql(if is_excluded { " AND NOT (" } else { " AND (" });
        for (idx, branch) in branches.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(" OR ");
            }
            stmt.append(branch);
        }
        stmt.push_sql(")");
    }
}

// ============================================================================
// 2. SecurityWatchlistQueryBinder (`OnWatchlist` / `NotOnWatchlist`)
// ============================================================================

/// Returns `true` when `value` contains a client-injected `__BoundWatchlist` operator.
pub fn contains_bound_watchlist_operator(value: &Value) -> bool {
    match value {
        Value::Array(arr) => arr.iter().any(contains_bound_watchlist_operator),
        Value::Object(obj) => {
            if obj.get("_type").and_then(Value::as_str) == Some(BOUND_WATCHLIST_OP_TYPE) {
                return true;
            }
            obj.values().any(contains_bound_watchlist_operator)
        }
        _ => false,
    }
}

fn normalize_watchlist_name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

fn collect_watchlist_names(value: &Value, names: &mut Vec<String>) {
    match value {
        Value::Array(arr) => {
            for item in arr {
                collect_watchlist_names(item, names);
            }
        }
        Value::Object(obj) => {
            if let Some(op_type) = obj.get("_type").and_then(Value::as_str) {
                if matches!(op_type, "OnWatchlist" | "NotOnWatchlist") {
                    if let Some(name) = obj
                        .get("value")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        names.push(name.to_string());
                    }
                    return;
                }
            }
            for v in obj.values() {
                collect_watchlist_names(v, names);
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone)]
struct LoadedWatchlist {
    exact_values: Vec<String>,
    patterns: Vec<String>,
    ranges: Vec<String>,
    threat_intel_feed: Option<Value>,
}

impl LoadedWatchlist {
    fn estimated_url_bytes(&self) -> usize {
        let mut total = 0usize;
        for v in &self.exact_values {
            total += v.len() * 2 + 16;
        }
        for p in &self.patterns {
            total += p.len() * 2 + 32;
        }
        for r in &self.ranges {
            total += r.len() * 2 + 32;
        }
        total
    }

    fn to_bound_operator(&self, negated: bool) -> Value {
        let mut obj = Map::new();
        obj.insert(
            "_type".to_string(),
            Value::String(BOUND_WATCHLIST_OP_TYPE.to_string()),
        );
        obj.insert("negated".to_string(), Value::Bool(negated));
        obj.insert(
            "exactValues".to_string(),
            Value::Array(
                self.exact_values
                    .iter()
                    .map(|s| Value::String(s.clone()))
                    .collect(),
            ),
        );
        obj.insert(
            "patterns".to_string(),
            Value::Array(
                self.patterns
                    .iter()
                    .map(|s| Value::String(s.clone()))
                    .collect(),
            ),
        );
        obj.insert(
            "ranges".to_string(),
            Value::Array(
                self.ranges
                    .iter()
                    .map(|s| Value::String(s.clone()))
                    .collect(),
            ),
        );
        if let Some(ref feed) = self.threat_intel_feed {
            obj.insert("threatIntelFeed".to_string(), feed.clone());
        }
        Value::Object(obj)
    }
}

fn format_missing_watchlists_message(missing: &[String]) -> String {
    if missing.len() == 1 {
        format!(
            "Watchlist \"{}\" was not found in this project.",
            missing[0]
        )
    } else {
        let quoted: Vec<String> = missing.iter().map(|n| format!("\"{n}\"")).collect();
        format!(
            "Watchlists {} were not found in this project.",
            quoted.join(", ")
        )
    }
}

fn rewrite_watchlist_operators(value: &mut Value, loaded: &HashMap<String, LoadedWatchlist>) {
    match value {
        Value::Array(arr) => {
            for item in arr {
                rewrite_watchlist_operators(item, loaded);
            }
        }
        Value::Object(obj) => {
            if let Some(op_type) = obj.get("_type").and_then(Value::as_str) {
                if matches!(op_type, "OnWatchlist" | "NotOnWatchlist") {
                    let negated = op_type == "NotOnWatchlist";
                    if let Some(name) = obj.get("value").and_then(Value::as_str) {
                        let key = normalize_watchlist_name_key(name);
                        if let Some(wl) = loaded.get(&key) {
                            *value = wl.to_bound_operator(negated);
                            return;
                        }
                    }
                }
            }
            for v in obj.values_mut() {
                rewrite_watchlist_operators(v, loaded);
            }
        }
        _ => {}
    }
}

/// Returns `true` when `entity_type` represents an IP address watchlist (matching Node's
/// `"IP Address"` as well as legacy `"IPAddress"`, `"IpAddress"`, `"IP"`, `"CIDR"`).
pub(crate) fn is_ip_entity_type(entity_type: &str) -> bool {
    let norm = entity_type.trim().to_ascii_lowercase();
    matches!(norm.as_str(), "ip address" | "ipaddress" | "ip" | "cidr")
}

/// Returns `true` when `entity_type` represents a file hash watchlist (matching Node's
/// `"File Hash"` as well as legacy `"FileHash"` and `"Hash"`).
pub(crate) fn is_file_hash_entity_type(entity_type: &str) -> bool {
    let norm = entity_type.trim().to_ascii_lowercase();
    matches!(norm.as_str(), "file hash" | "filehash" | "hash")
}

/// Returns `true` when `source` represents a Threat Intel Feed watchlist (matching Node's
/// `"Threat Intel Feed"` as well as legacy `"ThreatIntelFeed"`).
pub(crate) fn is_threat_intel_feed_source(source: &str) -> bool {
    let norm = source.trim().to_ascii_lowercase();
    matches!(norm.as_str(), "threat intel feed" | "threatintelfeed")
}

fn indicator_types_for_entity_type(entity_type: &str) -> Vec<&'static str> {
    if is_ip_entity_type(entity_type) {
        return vec!["ipv4-addr", "ipv6-addr"];
    }
    if is_file_hash_entity_type(entity_type) {
        return vec!["file-hash-sha256", "file-hash-sha1", "file-hash-md5"];
    }
    match entity_type.trim().to_ascii_lowercase().as_str() {
        "domain" => vec!["domain-name"],
        "url" => vec!["url"],
        "email" => vec!["email-addr"],
        _ => Vec::new(),
    }
}

fn build_loaded_watchlist(
    entity_type: &str,
    source: &str,
    threat_intel_feed_id: Option<Uuid>,
    project_id: &str,
    values: Option<&[String]>,
) -> LoadedWatchlist {
    let mut exact_values = Vec::new();
    let mut patterns = Vec::new();
    let mut ranges = Vec::new();
    let mut threat_intel_feed = None;

    if is_threat_intel_feed_source(source) {
        if let Some(feed_id) = threat_intel_feed_id {
            let types = indicator_types_for_entity_type(entity_type);
            threat_intel_feed = Some(json!({
                "projectId": project_id,
                "feedId": feed_id.to_string(),
                "indicatorTypes": types,
            }));
        }
    } else if let Some(values) = values {
        let entity_type = if is_ip_entity_type(entity_type) {
            IP_ADDRESS
        } else {
            entity_type
        };
        let list = split_values(values.iter().map(String::as_str), entity_type);
        (exact_values, patterns, ranges) = (list.exact_values, list.patterns, list.ranges);
    }

    LoadedWatchlist {
        exact_values,
        patterns,
        ranges,
        threat_intel_feed,
    }
}

/// What binding a query's watchlists met.
#[derive(Debug)]
pub enum WatchlistBindError {
    /// The query names lists its project does not have, each once as first written (Node's
    /// `SecurityWatchlistMissingException`).
    Missing(Vec<String>),
    /// Anything else, as the routes answer it.
    Refused(AnalyticsApiError),
}

impl From<AnalyticsApiError> for WatchlistBindError {
    fn from(error: AnalyticsApiError) -> Self {
        Self::Refused(error)
    }
}

impl From<WatchlistBindError> for AnalyticsApiError {
    fn from(error: WatchlistBindError) -> Self {
        match error {
            WatchlistBindError::Missing(names) => {
                Self::BadData(format_missing_watchlists_message(&names))
            }
            WatchlistBindError::Refused(error) => error,
        }
    }
}

/// Authorizes and binds all `OnWatchlist` / `NotOnWatchlist` operators in a
/// `SecurityEventItemV1` query (`SecurityWatchlistQueryBinder.bindQuery`).
pub async fn bind_security_watchlists(
    query: &mut Map<String, Value>,
    caller: &CallerContext,
    pg_pool: Option<&PgPool>,
) -> Result<(), AnalyticsApiError> {
    Ok(bind_security_watchlists_naming_missing(query, caller, pg_pool).await?)
}

/// [`bind_security_watchlists`], saying which lists the project does not have apart from the
/// other refusals, for a reader that answers them in words of its own (a scheduled hunt's run).
pub async fn bind_security_watchlists_naming_missing(
    query: &mut Map<String, Value>,
    caller: &CallerContext,
    pg_pool: Option<&PgPool>,
) -> Result<(), WatchlistBindError> {
    let mut names = Vec::new();
    for v in query.values() {
        collect_watchlist_names(v, &mut names);
    }
    if names.is_empty() {
        return Ok(());
    }

    if caller.is_multi_tenant_query {
        return Err(AnalyticsApiError::BadData(
            "Watchlists are matched in one project at a time.".into(),
        )
        .into());
    }
    let project_id = caller
        .tenant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if caller.is_root || caller.is_master_admin {
                query.get("projectId").and_then(Value::as_str)
            } else {
                None
            }
        })
        .ok_or_else(|| {
            AnalyticsApiError::BadData("A search naming a watchlist requires a project ID.".into())
        })?
        .to_string();

    // Enforce caller's permission to read SecurityWatchlist in this project.
    if !(caller.is_root || caller.is_master_admin) {
        if let Some(wl_table) = find_pg_table("SecurityWatchlist") {
            let props = interaction_props_for_caller(caller);
            let rbac = RbacEngine::new();
            rbac.check_query_permissions(
                wl_table,
                &Map::new(),
                None,
                None,
                &props,
                DatabaseRequestType::Read,
                None,
            )
            .map_err(|e| AnalyticsApiError::NotAuthorized(e.to_string()))?;
        }
    }

    let pool = pg_pool.ok_or_else(|| {
        AnalyticsApiError::Internal(
            "PostgreSQL pool is required to bind security watchlists.".into(),
        )
    })?;
    let project_uuid = Uuid::parse_str(&project_id)
        .map_err(|_| AnalyticsApiError::BadData("Invalid Project ID".into()))?;

    let unique_lower_names: Vec<String> = {
        let mut seen = BTreeSet::new();
        for n in &names {
            seen.insert(normalize_watchlist_name_key(n));
        }
        seen.into_iter().collect()
    };

    let wl_rows = sqlx::query(
        r#"SELECT _id, name, "entityType", source, "threatIntelFeedId"
           FROM "SecurityWatchlist"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND LOWER(TRIM(name)) = ANY($2)
           ORDER BY _id ASC"#,
    )
    .bind(project_uuid)
    .bind(&unique_lower_names)
    .fetch_all(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(format!("SecurityWatchlist lookup failed: {e}")))?;

    let mut manual_ids: Vec<Uuid> = Vec::new();
    struct RawWl {
        id: Uuid,
        name_key: String,
        entity_type: String,
        source: String,
        threat_intel_feed_id: Option<Uuid>,
    }
    let mut raw_wls: Vec<RawWl> = Vec::with_capacity(wl_rows.len());
    for row in wl_rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let name: String = row.try_get("name").unwrap_or_default();
        let entity_type: String = row
            .try_get::<Option<String>, _>("entityType")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Other".to_string());
        let source: String = row
            .try_get::<Option<String>, _>("source")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Values".to_string());
        let feed_id: Option<Uuid> = row
            .try_get::<Option<Uuid>, _>("threatIntelFeedId")
            .ok()
            .flatten();
        if !is_threat_intel_feed_source(&source) {
            manual_ids.push(id);
        }
        raw_wls.push(RawWl {
            id,
            name_key: normalize_watchlist_name_key(&name),
            entity_type,
            source,
            threat_intel_feed_id: feed_id,
        });
    }

    let found_keys: BTreeSet<&str> = raw_wls.iter().map(|w| w.name_key.as_str()).collect();
    let mut missing: Vec<String> = Vec::new();
    let mut missing_seen: BTreeSet<String> = BTreeSet::new();
    for name in &names {
        let key = normalize_watchlist_name_key(name);
        if !found_keys.contains(key.as_str()) && missing_seen.insert(key) {
            missing.push(name.clone());
        }
    }
    if !missing.is_empty() {
        return Err(WatchlistBindError::Missing(missing));
    }

    let mut items_by_wl: HashMap<Uuid, Vec<String>> = HashMap::new();
    if !manual_ids.is_empty() {
        let item_rows = sqlx::query(
            r#"SELECT "securityWatchlistId", value
               FROM "SecurityWatchlistItem"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "securityWatchlistId" = ANY($2)
                 AND ("expiresAt" IS NULL OR "expiresAt" > now())
               ORDER BY _id ASC"#,
        )
        .bind(project_uuid)
        .bind(&manual_ids)
        .fetch_all(pool)
        .await
        .map_err(|e| {
            AnalyticsApiError::Internal(format!("SecurityWatchlistItem lookup failed: {e}"))
        })?;

        for row in item_rows {
            if let (Ok(wl_id), Ok(val)) = (
                row.try_get::<Uuid, _>("securityWatchlistId"),
                row.try_get::<String, _>("value"),
            ) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    items_by_wl
                        .entry(wl_id)
                        .or_default()
                        .push(trimmed.to_string());
                }
            }
        }
    }

    let mut loaded: HashMap<String, LoadedWatchlist> = HashMap::new();
    let mut total_bytes = 0usize;

    for wl in raw_wls {
        let entry = build_loaded_watchlist(
            &wl.entity_type,
            &wl.source,
            wl.threat_intel_feed_id,
            &project_id,
            items_by_wl.get(&wl.id).map(Vec::as_slice),
        );
        total_bytes += entry.estimated_url_bytes();
        loaded.insert(wl.name_key, entry);
    }

    if total_bytes > MAX_WATCHLIST_SEARCH_PARAMETER_BYTES {
        return Err(AnalyticsApiError::BadData(format!(
            "The watchlists in this search exceed the maximum parameter size ({} KB).",
            total_bytes.div_ceil(1024)
        ))
        .into());
    }

    for val in query.values_mut() {
        rewrite_watchlist_operators(val, &loaded);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_ch::StatementGenerator;
    use ou_schema_ir::find_ch_table;

    /// A request has room for a hundred thousand of them.
    #[test]
    fn each_resource_of_a_long_selection_is_kept_once_in_a_moment() {
        let hosts: Vec<String> = (0..50_000).map(|host| format!("host-{host:05}")).collect();
        let twice = [&hosts[..], &hosts].concat();
        let started = std::time::Instant::now();
        let selected = parse_resource_filter_selections(Some(&json!({ "hostId": twice })));
        let took = started.elapsed();
        assert_eq!(selected.get("hostId"), Some(&hosts));
        assert!(took < std::time::Duration::from_secs(20), "{took:?}");
    }

    #[test]
    fn watchlist_entity_and_source_normalization_matches_ou_security() {
        for ip in [
            "IP Address",
            "ip address",
            "IPAddress",
            "IpAddress",
            "IP",
            "CIDR",
        ] {
            assert!(is_ip_entity_type(ip), "expected IP entity type for {ip}");
            assert_eq!(
                indicator_types_for_entity_type(ip),
                vec!["ipv4-addr", "ipv6-addr"]
            );
        }

        for fh in ["File Hash", "file hash", "FileHash", "Hash"] {
            assert!(
                is_file_hash_entity_type(fh),
                "expected File Hash entity type for {fh}"
            );
            assert_eq!(
                indicator_types_for_entity_type(fh),
                vec!["file-hash-sha256", "file-hash-sha1", "file-hash-md5"]
            );
        }

        assert_eq!(
            indicator_types_for_entity_type("Domain"),
            vec!["domain-name"]
        );
        assert_eq!(indicator_types_for_entity_type("URL"), vec!["url"]);
        assert_eq!(indicator_types_for_entity_type("Email"), vec!["email-addr"]);

        assert!(is_threat_intel_feed_source("Threat Intel Feed"));
        assert!(is_threat_intel_feed_source("ThreatIntelFeed"));
        assert!(is_threat_intel_feed_source("  threat intel feed "));
        assert!(!is_threat_intel_feed_source("Manual"));
        assert!(!is_threat_intel_feed_source("Values"));
    }

    #[test]
    fn ip_address_watchlist_compiles_ipv4_and_ipv6_cidrs_with_is_ip_address_in_range(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let project_id = "11111111-1111-1111-1111-111111111111";
        let values = vec![
            "10.20.0.0/16".to_string(),
            "2001:db8::/32".to_string(),
            "192.0.2.55".to_string(),
            // Quotes are part of a value.
            "\"192.0.2.56\"".to_string(),
            "198.51.100.*".to_string(),
        ];
        let loaded =
            build_loaded_watchlist("IP Address", "Manual", None, project_id, Some(&values));
        assert_eq!(
            loaded.ranges,
            vec!["10.20.0.0/16".to_string(), "2001:db8::/32".to_string()]
        );
        assert_eq!(loaded.exact_values, ["192.0.2.55", "\"192.0.2.56\""]);
        assert_eq!(loaded.patterns, vec!["198.51.100.*".to_string()]);

        let mut query = Map::new();
        query.insert(
            "principalIp".to_string(),
            json!({ "_type": "OnWatchlist", "value": "Blocked IPs" }),
        );
        let mut map = HashMap::new();
        map.insert(normalize_watchlist_name_key("Blocked IPs"), loaded);
        for v in query.values_mut() {
            rewrite_watchlist_operators(v, &map);
        }

        let sec_table =
            find_ch_table("SecurityEventItemV1").ok_or("SecurityEventItemV1 table not found")?;
        let gen = StatementGenerator::new(sec_table, "oneuptime");
        let where_stmt = gen.to_where_statement(&query, None)?;
        assert!(
            where_stmt.sql.contains("isIPAddressInRange("),
            "expected isIPAddressInRange in compiled ClickHouse WHERE SQL: {}",
            where_stmt.sql
        );
        assert!(where_stmt.sql.contains("isIPv4String("));
        assert!(where_stmt.sql.contains("isIPv6String("));
        let param_values: Vec<&str> = where_stmt.params.values().map(String::as_str).collect();
        assert!(
            param_values.contains(&"10.20.0.0/16")
                || where_stmt
                    .params
                    .values()
                    .any(|v| v.eq_ignore_ascii_case(&hex::encode("10.20.0.0/16"))),
            "expected IPv4 CIDR in query params: {:?}",
            where_stmt.params
        );
        assert!(
            param_values.contains(&"2001:db8::/32")
                || where_stmt
                    .params
                    .values()
                    .any(|v| v.eq_ignore_ascii_case(&hex::encode("2001:db8::/32"))),
            "expected IPv6 CIDR in query params: {:?}",
            where_stmt.params
        );
        Ok(())
    }

    #[test]
    fn threat_intel_feed_source_and_file_hash_indicator_types_bind_properly() {
        let feed_id = Uuid::nil();
        let loaded = build_loaded_watchlist(
            "File Hash",
            "Threat Intel Feed",
            Some(feed_id),
            "11111111-1111-1111-1111-111111111111",
            None,
        );
        let feed = loaded.threat_intel_feed.as_ref();
        assert!(feed.is_some(), "expected Threat Intel Feed to bind");
        assert_eq!(
            feed.and_then(|f| f.get("indicatorTypes")),
            Some(&json!([
                "file-hash-sha256",
                "file-hash-sha1",
                "file-hash-md5"
            ]))
        );
    }

    #[test]
    fn simple_facet_specs_entity_keys_and_selections_cover_all_variants() {
        let pid = "00000000-0000-0000-0000-000000000001";
        for key in [
            "hostId",
            "dockerHostId",
            "podmanHostId",
            "kubernetesClusterId",
            "dockerSwarmClusterId",
            "proxmoxClusterId",
            "openStackCloudId",
            "vmwareVCenterId",
            "xcpNgPoolId",
            "cephClusterId",
            "storageArrayId",
            "serverlessFunctionId",
            "iotFleetId",
        ] {
            let spec = simple_facet_spec(key);
            assert!(spec.is_some(), "missing spec for {key}");
            if let Some(s) = spec {
                assert!(!s.pg_table.is_empty());
                if let Some(f) = s.entity_key_fn {
                    assert_eq!(f(pid, "example-name").len(), 16);
                }
            }
        }
        assert!(simple_facet_spec("unknownFacet").is_none());
        assert_eq!(key_for_database_server_row(pid, "row-1").len(), 16);
        assert!(
            key_for_database_endpoint(pid, "db.internal:5432@prod-k8s", Some("postgresql"))
                .is_some()
        );
        assert!(key_for_database_endpoint(pid, "", Some("postgresql")).is_none());

        // parse_resource_filter_selections: array dedup, single string, unknown key, blanks
        let sel = parse_resource_filter_selections(Some(&json!({
            "hostId": [" a ", "a", "", "b"],
            "serviceId": " svc-1 ",
            "unknownId": ["x"],
            "monitorId": 123
        })));
        assert_eq!(
            sel.get("hostId"),
            Some(&vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(sel.get("serviceId"), Some(&vec!["svc-1".to_string()]));
        assert!(!sel.contains_key("unknownId"));
        assert!(!sel.contains_key("monitorId"));
        assert!(parse_resource_filter_selections(None).is_empty());

        // extract_member_entity_keys: Object, Array of strings, Array of {key}, invalid
        let k1 = "0123456789abcdef";
        let k2 = "FEDCBA9876543210";
        assert_eq!(
            extract_member_entity_keys(&json!({ k1: true, "short": true })),
            vec![k1.to_string()]
        );
        assert_eq!(
            extract_member_entity_keys(&json!([k1, { "key": k2 }, "bad", 42])),
            vec![k1.to_string(), k2.to_ascii_lowercase()]
        );
        assert!(extract_member_entity_keys(&json!(123)).is_empty());

        // Watchlist name collection, LoadedWatchlist encoding & rewrite
        let mut query = json!({
            "and": [
                { "src": { "_type": "OnWatchlist", "value": " Blocklist " } },
                { "dst": { "_type": "NotOnWatchlist", "value": "Allowlist" } },
                { "blank": { "_type": "OnWatchlist", "value": "   " } }
            ]
        });
        let mut names = Vec::new();
        collect_watchlist_names(&query, &mut names);
        assert_eq!(names, vec!["Blocklist", "Allowlist"]);
        assert!(!contains_bound_watchlist_operator(&query));

        let wl = LoadedWatchlist {
            exact_values: vec!["1.2.3.4".to_string()],
            patterns: vec!["*.evil.com".to_string()],
            ranges: vec!["10.0.0.0/8".to_string()],
            threat_intel_feed: Some(json!({ "id": "feed-1" })),
        };
        assert!(wl.estimated_url_bytes() > 0);
        let mut loaded = HashMap::new();
        loaded.insert(normalize_watchlist_name_key("Blocklist"), wl.clone());
        loaded.insert(normalize_watchlist_name_key("Allowlist"), wl);
        rewrite_watchlist_operators(&mut query, &loaded);
        assert!(contains_bound_watchlist_operator(&query));

        assert!(format_missing_watchlists_message(&["Alpha".to_string()])
            .contains("Watchlist \"Alpha\""));
        assert!(
            format_missing_watchlists_message(&["A".to_string(), "B".to_string()])
                .contains("Watchlists")
        );

        // indicator_types_for_entity_type + build_loaded_watchlist across all entity types
        for (entity_type, expected_len) in [
            ("IP Address", 2),
            ("File Hash", 3),
            ("Domain", 1),
            ("URL", 1),
            ("Email", 1),
            ("Other", 0),
        ] {
            assert_eq!(
                indicator_types_for_entity_type(entity_type).len(),
                expected_len
            );
            let feed_wl = build_loaded_watchlist(
                entity_type,
                "Threat Intel Feed",
                Some(Uuid::new_v4()),
                pid,
                None,
            );
            assert!(feed_wl.threat_intel_feed.is_some());
        }
        let manual_wl = build_loaded_watchlist(
            "IP Address",
            "Values",
            None,
            pid,
            Some(&[
                "10.0.0.0/8".to_string(),
                "192.168.*".to_string(),
                "1.2.3.4".to_string(),
                "   ".to_string(),
            ]),
        );
        assert_eq!(manual_wl.ranges, vec!["10.0.0.0/8"]);
        assert_eq!(manual_wl.patterns, vec!["192.168.*"]);
        assert_eq!(manual_wl.exact_values, vec!["1.2.3.4"]);

        // append_resource_scopes_to_statement: included, excluded, entityIds, entityKeys, attributes, empty skip
        let mut stmt = Statement::from_sql("SELECT 1 FROM LogItemV3 WHERE TRUE");
        append_resource_scopes_to_statement(
            &mut stmt,
            &[
                json!("not-an-object"),
                json!({}),
                json!({
                    "entityIds": ["e1"],
                    "entityKeys": ["0123456789abcdef"],
                    "attributeKey": "host.name",
                    "attributeValues": ["web-01"]
                }),
                json!({
                    "isExcluded": true,
                    "entityIds": ["e2"]
                }),
            ],
        );
        let sql = &stmt.sql;
        assert!(sql.contains("primaryEntityId IN"));
        assert!(sql.contains("hasAny(entityKeys,"));
        assert!(sql.contains("attributes["));
        assert!(sql.contains("AND NOT ("));
    }

    #[tokio::test]
    async fn bind_security_watchlists_and_resource_entity_filters_error_branches() {
        // rewrite_resource_entity_filters strips client resourceEntityScopes and handles included/excluded without PG.
        let mut q = Map::new();
        q.insert(
            RESOURCE_ENTITY_SCOPES_KEY.to_string(),
            json!([{"entityIds": ["spoof"]}]),
        );
        q.insert(
            RESOURCE_FILTERS_KEY.to_string(),
            json!({ "hostId": ["h1"] }),
        );
        q.insert(
            EXCLUDED_RESOURCE_FILTERS_KEY.to_string(),
            json!({ "serviceId": ["s1"] }),
        );
        rewrite_resource_entity_filters(&mut q, None, None).await;
        assert!(q.contains_key(RESOURCE_ENTITY_SCOPES_KEY));

        // bind_security_watchlists error branches: multi-tenant, missing projectId, missing PG, invalid UUID.
        let mut wl_query = Map::new();
        wl_query.insert(
            "src".to_string(),
            json!({ "_type": "OnWatchlist", "value": "BadIPs" }),
        );

        let mut mt_caller = CallerContext::root("");
        mt_caller.is_multi_tenant_query = true;
        assert!(bind_security_watchlists(&mut wl_query, &mt_caller, None)
            .await
            .is_err());

        let mut no_proj_caller = CallerContext::root("");
        no_proj_caller.tenant_id = None;
        assert!(
            bind_security_watchlists(&mut wl_query, &no_proj_caller, None)
                .await
                .is_err()
        );

        let with_proj = CallerContext::root(Uuid::new_v4().to_string());
        assert!(bind_security_watchlists(&mut wl_query, &with_proj, None)
            .await
            .is_err());

        let bad_proj = CallerContext::root("not-a-uuid");
        assert!(bind_security_watchlists(&mut wl_query, &bad_proj, None)
            .await
            .is_err());
    }
}
