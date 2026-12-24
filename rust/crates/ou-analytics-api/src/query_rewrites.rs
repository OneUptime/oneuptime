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
use ou_databases::endpoint::parse_endpoint as parse_database_endpoint;
use ou_db_ch::{
    compute_entity_key, key_for_host, key_for_k8s_cluster, ParamOptions, Statement,
    BOUND_WATCHLIST_OP_TYPE,
};
use ou_db_pg::{DatabaseRequestType, RbacEngine};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::IpAddr;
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
        let mut deduped = Vec::new();
        for id in ids {
            if !deduped.contains(&id) {
                deduped.push(id);
            }
        }
        if !deduped.is_empty() {
            out.insert(facet_key.clone(), deduped);
        }
    }
    out
}

async fn resolve_simple_identifiers(
    pool: &PgPool,
    project_uuid: Uuid,
    spec: &SimpleFacetSpec,
    ids: &[String],
) -> Vec<String> {
    let uuids: Vec<Uuid> = ids.iter().filter_map(|s| Uuid::parse_str(s).ok()).collect();
    if uuids.is_empty() {
        return Vec::new();
    }
    let sql = format!(
        r#"SELECT "{col}" AS ident FROM "{tbl}"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND _id = ANY($2)"#,
        col = spec.pg_column,
        tbl = spec.pg_table,
    );
    match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_uuid)
        .bind(&uuids)
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|r| r.try_get::<Option<String>, _>("ident").ok().flatten())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Err(err) => {
            tracing::warn!(
                error = %err,
                table = spec.pg_table,
                "ResourceEntityFilter lookup failed; degrading to primaryEntityId only"
            );
            Vec::new()
        }
    }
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

async fn resolve_database_server_keys(
    pool: &PgPool,
    project_id: &str,
    project_uuid: Uuid,
    ids: &[String],
) -> Vec<String> {
    let uuids: Vec<Uuid> = ids.iter().filter_map(|s| Uuid::parse_str(s).ok()).collect();
    if uuids.is_empty() {
        return Vec::new();
    }
    let rows = match sqlx::query(
        r#"SELECT _id, "dbSystem", "memberEntityKeys"
           FROM "DatabaseServer"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND _id = ANY($2)"#,
    )
    .bind(project_uuid)
    .bind(&uuids)
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "DatabaseServer ResourceEntityFilter lookup failed; degrading to primaryEntityId"
            );
            return Vec::new();
        }
    };

    let row_uuids: Vec<Uuid> = rows
        .iter()
        .filter_map(|r| r.try_get::<Uuid, _>("_id").ok())
        .collect();
    if row_uuids.is_empty() {
        return Vec::new();
    }

    let ep_rows = sqlx::query(
        r#"SELECT "databaseServerId", endpoint
           FROM "DatabaseServerEndpoint"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "databaseServerId" = ANY($2)
           ORDER BY "isPrimary" DESC, "createdAt" ASC"#,
    )
    .bind(project_uuid)
    .bind(&row_uuids)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut endpoints_by_row: HashMap<Uuid, Vec<String>> = HashMap::new();
    for ep in ep_rows {
        if let (Ok(owner), Ok(Some(endpoint))) = (
            ep.try_get::<Uuid, _>("databaseServerId"),
            ep.try_get::<Option<String>, _>("endpoint"),
        ) {
            if !endpoint.trim().is_empty() {
                endpoints_by_row
                    .entry(owner)
                    .or_default()
                    .push(endpoint.trim().to_string());
            }
        }
    }

    let mut keys: BTreeSet<String> = BTreeSet::new();
    for row in rows {
        let Ok(rid) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let rid_str = rid.to_string();
        let db_system: Option<String> = row.try_get("dbSystem").ok().flatten();
        keys.insert(key_for_database_server_row(project_id, &rid_str));
        if let Some(eps) = endpoints_by_row.get(&rid) {
            keys.extend(
                eps.iter().filter_map(|ep| {
                    key_for_database_endpoint(project_id, ep, db_system.as_deref())
                }),
            );
        }
        if let Ok(Some(member_json)) = row.try_get::<Option<Value>, _>("memberEntityKeys") {
            for mk in extract_member_entity_keys(&member_json) {
                keys.insert(mk);
            }
        }
    }
    keys.into_iter().collect()
}

async fn resolve_one_scope(
    pool: Option<&PgPool>,
    project_id: Option<&str>,
    facet_key: &str,
    ids: &[String],
    is_excluded: bool,
) -> Value {
    let mut scope = Map::new();
    scope.insert(
        "entityIds".to_string(),
        Value::Array(ids.iter().map(|s| Value::String(s.clone())).collect()),
    );
    let mut entity_keys: Vec<String> = Vec::new();

    if let (Some(pg), Some(pid)) = (pool, project_id) {
        if let Ok(project_uuid) = Uuid::parse_str(pid.trim()) {
            if facet_key == "databaseServerId" {
                entity_keys = resolve_database_server_keys(pg, pid, project_uuid, ids).await;
            } else if let Some(spec) = simple_facet_spec(facet_key) {
                let idents = resolve_simple_identifiers(pg, project_uuid, &spec, ids).await;
                if !idents.is_empty() {
                    if let Some(key_fn) = spec.entity_key_fn {
                        let mut uniq: BTreeSet<String> = BTreeSet::new();
                        for ident in &idents {
                            uniq.insert(key_fn(pid, ident));
                        }
                        entity_keys = uniq.into_iter().collect();
                    }
                    scope.insert(
                        "attributeKey".to_string(),
                        Value::String(spec.attribute_key.to_string()),
                    );
                    scope.insert(
                        "attributeValues".to_string(),
                        Value::Array(idents.into_iter().map(Value::String).collect()),
                    );
                }
            }
        }
    }

    scope.insert(
        "entityKeys".to_string(),
        Value::Array(entity_keys.into_iter().map(Value::String).collect()),
    );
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

/// Returns `true` when `text` is a valid IPv4 or IPv6 CIDR range (`addr/prefix`).
fn is_valid_ip_cidr(text: &str) -> bool {
    let Some((addr_part, prefix_part)) = text.split_once('/') else {
        return false;
    };
    let Ok(prefix) = prefix_part.trim().parse::<u8>() else {
        return false;
    };
    match addr_part.trim().parse::<IpAddr>() {
        Ok(IpAddr::V4(_)) => prefix <= 32,
        Ok(IpAddr::V6(_)) => prefix <= 128,
        Err(_) => false,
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

/// Normalizes a watchlist value (trims whitespace and strips matching enclosing quotes,
/// aligned with `ou_security::watchlist::normalize_watchlist_value`).
fn normalize_watchlist_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].trim().to_string()
    } else {
        trimmed.to_string()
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
        let is_ip_list = is_ip_entity_type(entity_type);
        for raw in values {
            let v = normalize_watchlist_value(raw);
            if v.is_empty() {
                continue;
            }
            if is_ip_list && is_valid_ip_cidr(&v) {
                ranges.push(v);
            } else if v.contains('*') || v.contains('?') {
                patterns.push(v.to_lowercase());
            } else {
                exact_values.push(v.to_lowercase());
            }
        }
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
            "\"2001:db8::/32\"".to_string(),
            "192.0.2.55".to_string(),
            "198.51.100.*".to_string(),
        ];
        let loaded =
            build_loaded_watchlist("IP Address", "Manual", None, project_id, Some(&values));
        assert_eq!(
            loaded.ranges,
            vec!["10.20.0.0/16".to_string(), "2001:db8::/32".to_string()]
        );
        assert_eq!(loaded.exact_values, vec!["192.0.2.55".to_string()]);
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

        // Watchlist name collection, CIDR check, LoadedWatchlist encoding & rewrite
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

        assert!(is_valid_ip_cidr("10.0.0.0/8"));
        assert!(!is_valid_ip_cidr("10.0.0.0/33"));
        assert!(is_valid_ip_cidr("2001:db8::/64"));
        assert!(!is_valid_ip_cidr("2001:db8::/129"));
        assert!(!is_valid_ip_cidr("not-a-cidr"));
        assert!(!is_valid_ip_cidr("10.0.0.1/abc"));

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
