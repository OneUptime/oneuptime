//! Scoped telemetry for one monitored infrastructure resource (Node's
//! `QueryResourceTelemetryTool` in `Common/Server/Utils/AI/Toolbox/ResourceTools.ts`,
//! `#15774`, `#15634`):
//! - Resolves the requested `(resourceType, resourceId)` against PostgreSQL (using explicit
//!   non-secret column allowlists — never credentials) and resolves secondary resource memberships
//!   (OTLP entity keys, legacy attributes, `DatabaseServerEndpoint` + `memberEntityKeys`,
//!   `DockerHost`/`PodmanHost` container runtime, `CloudResource` `telemetryAttributes` or
//!   `resource.cloud.*`, `NetworkDevice` primary ID / `networkDevice.id`).
//! - Queries ClickHouse strictly scoped to that resource across `MetricItemV3`, `LogItemV3`, and
//!   `SpanItemV3`:
//!   - `metrics`: discovers metric names when `metricName` is omitted; returns a bounded trend
//!     (<= 49 buckets) or whole-window summary when `metricName` is provided; supports `attributes`
//!     filtering (without letting a caller override the resource's own scope attributes), `groupBy`,
//!     automatic splitting of host metrics (`system.cpu.utilization`, `system.memory.*`,
//!     `system.filesystem.*`, etc.), and `Sum` defaults for additive Azure cloud resource metrics
//!     (Service Bus Namespace, Event Hubs Namespace, Container App).
//!   - `logs`: returns severity volume counts over time — never raw log messages.
//!   - `traces`: returns operation/error/latency summaries ranked by span volume, with `rootOnly`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;

use chrono::{DateTime, Utc};
use ou_databases::endpoint::parse_endpoint as parse_database_endpoint;
use ou_db_ch::{compute_entity_key, key_for_host, key_for_k8s_cluster};
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use ou_sandbox::js::utf16::{utf16_len, utf16_slice};
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::agentic::ToolExecutionOutcome;
use crate::tool_serialize::{
    arg_boolean, arg_number, arg_string, arg_time_range, iso, js_trim, parse_node_uuid,
    serialize_rows, Row, TimeRange, HIDE_ALL,
};
use crate::toolbox::ChSelectQuery;

/// The most buckets a resource's logs are read in.
const MAX_LOG_BUCKETS: f64 = 48.0;
/// The most buckets a metric trend is read in.
const MAX_TREND_BUCKETS: i64 = 49;
/// The most series one grouped metric read returns, highest peak first.
const MAX_SERIES: usize = 10;
/// Safety row cap for grouped metric SQL reads.
const MAX_GROUPED_SQL_ROWS: usize = 10_000;
/// How a bucket with no data reads in a grouped trend.
const TREND_GAP: &str = "\u{b7}";

const MAX_ATTRIBUTE_FILTERS: usize = 10;
const MAX_GROUP_BY_KEYS: usize = 3;
const MAX_ATTRIBUTE_KEY_LENGTH: usize = 256;
const MAX_ATTRIBUTE_VALUE_LENGTH: usize = 1024;

const SCOPE_NOTE: &str = "Scope is the parent resource; no individual child identity or namespace was selected. Missing telemetry is not evidence of health.";
const COUNTERS_NOTE: &str = "Counter Sum is a sum of exported samples, not a rate or increase.";
const AZURE_RESOURCE_ID_ATTRIBUTE: &str = "azuremonitor.resource_id";

/// How a resource's telemetry is told from everything else's.
#[derive(Debug, Clone, Copy)]
enum Identity {
    Named {
        column: &'static str,
        attribute_key: &'static str,
        key_for: Option<fn(&str, &str) -> String>,
    },
    Device,
    Database,
    Cloud,
}

/// One of the 16 infrastructure resource kinds (`AIResourceType`).
#[derive(Debug, Clone, Copy)]
pub struct ResourceKind {
    pub table: &'static str,
    identity: Identity,
    runtime: Option<&'static str>,
}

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

/// All 16 supported `AIResourceType` descriptors (`RESOURCE_DESCRIPTORS`).
pub const RESOURCE_KINDS: [ResourceKind; 16] = [
    ResourceKind {
        table: "Host",
        identity: Identity::Named {
            column: "hostIdentifier",
            attribute_key: "resource.host.name",
            key_for: Some(key_for_host),
        },
        runtime: None,
    },
    ResourceKind {
        table: "DockerHost",
        identity: Identity::Named {
            column: "hostIdentifier",
            attribute_key: "resource.host.name",
            key_for: Some(key_for_host),
        },
        runtime: Some("docker"),
    },
    ResourceKind {
        table: "PodmanHost",
        identity: Identity::Named {
            column: "hostIdentifier",
            attribute_key: "resource.host.name",
            key_for: Some(key_for_host),
        },
        runtime: Some("podman"),
    },
    ResourceKind {
        table: "KubernetesCluster",
        identity: Identity::Named {
            column: "clusterIdentifier",
            attribute_key: "resource.k8s.cluster.name",
            key_for: Some(key_for_k8s_cluster),
        },
        runtime: None,
    },
    ResourceKind {
        table: "DockerSwarmCluster",
        identity: Identity::Named {
            column: "name",
            attribute_key: "resource.docker.swarm.cluster.name",
            key_for: Some(key_for_docker_swarm_cluster),
        },
        runtime: None,
    },
    ResourceKind {
        table: "ProxmoxCluster",
        identity: Identity::Named {
            column: "name",
            attribute_key: "resource.proxmox.cluster.name",
            key_for: Some(key_for_proxmox_cluster),
        },
        runtime: None,
    },
    ResourceKind {
        table: "OpenStackCloud",
        identity: Identity::Named {
            column: "name",
            attribute_key: "resource.openstack.cloud.name",
            key_for: Some(key_for_openstack_cloud),
        },
        runtime: None,
    },
    ResourceKind {
        table: "VMwareVCenter",
        identity: Identity::Named {
            column: "name",
            attribute_key: "resource.vmware.vcenter.name",
            key_for: Some(key_for_vmware_vcenter),
        },
        runtime: None,
    },
    ResourceKind {
        table: "XcpNgPool",
        identity: Identity::Named {
            column: "poolIdentifier",
            attribute_key: "resource.xcp_ng.pool.id",
            key_for: Some(key_for_xcp_ng_pool),
        },
        runtime: None,
    },
    ResourceKind {
        table: "CephCluster",
        identity: Identity::Named {
            column: "name",
            attribute_key: "resource.ceph.cluster.name",
            key_for: Some(key_for_ceph_cluster),
        },
        runtime: None,
    },
    ResourceKind {
        table: "StorageArray",
        identity: Identity::Named {
            column: "name",
            attribute_key: "resource.storage.array.name",
            key_for: Some(key_for_storage_array),
        },
        runtime: None,
    },
    ResourceKind {
        table: "ServerlessFunction",
        identity: Identity::Named {
            column: "functionIdentifier",
            attribute_key: "resource.faas.name",
            key_for: None,
        },
        runtime: None,
    },
    ResourceKind {
        table: "CloudResource",
        identity: Identity::Cloud,
        runtime: None,
    },
    ResourceKind {
        table: "IoTFleet",
        identity: Identity::Named {
            column: "name",
            attribute_key: "resource.iot.fleet.name",
            key_for: None,
        },
        runtime: None,
    },
    ResourceKind {
        table: "NetworkDevice",
        identity: Identity::Device,
        runtime: None,
    },
    ResourceKind {
        table: "DatabaseServer",
        identity: Identity::Database,
        runtime: None,
    },
];

/// Looks up one of the 16 supported resource kinds by its exact model/table name.
pub fn find_resource_kind(name: &str) -> Option<&'static ResourceKind> {
    RESOURCE_KINDS.iter().find(|kind| kind.table == name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signal {
    Metrics,
    Logs,
    Traces,
}

impl Signal {
    fn parse(args: &Map<String, Value>) -> Result<Self, String> {
        match arg_string(args, "signal") {
            Some("metrics") => Ok(Self::Metrics),
            Some("logs") => Ok(Self::Logs),
            Some("traces") => Ok(Self::Traces),
            _ => Err("signal must be metrics, logs or traces.".to_string()),
        }
    }
}

/// How long a metric bucket is (`AggregationInterval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Interval {
    Total,
    Minute,
    FiveMinutes,
    FifteenMinutes,
    ThirtyMinutes,
    Hour,
    Day,
}

impl Interval {
    const fn name(self) -> &'static str {
        match self {
            Self::Total => "Total",
            Self::Minute => "Minute",
            Self::FiveMinutes => "FiveMinutes",
            Self::FifteenMinutes => "FifteenMinutes",
            Self::ThirtyMinutes => "ThirtyMinutes",
            Self::Hour => "Hour",
            Self::Day => "Day",
        }
    }

    const fn minutes(self) -> i64 {
        match self {
            Self::Total => 0,
            Self::Minute => 1,
            Self::FiveMinutes => 5,
            Self::FifteenMinutes => 15,
            Self::ThirtyMinutes => 30,
            Self::Hour => 60,
            Self::Day => 24 * 60,
        }
    }

    const fn words(self) -> &'static str {
        match self {
            Self::Total => "whole-window",
            Self::Minute => "1-minute",
            Self::FiveMinutes => "5-minute",
            Self::FifteenMinutes => "15-minute",
            Self::ThirtyMinutes => "30-minute",
            Self::Hour => "1-hour",
            Self::Day => "1-day",
        }
    }

    fn buckets_in(self, window: TimeRange) -> i64 {
        match self {
            Self::Total => 1,
            _ => (window.minutes() / self.minutes() as f64).ceil() as i64 + 1,
        }
    }

    fn for_trend(window: TimeRange) -> Self {
        [
            Self::Minute,
            Self::FiveMinutes,
            Self::FifteenMinutes,
            Self::ThirtyMinutes,
            Self::Hour,
        ]
        .into_iter()
        .find(|interval| interval.buckets_in(window) <= MAX_TREND_BUCKETS)
        .unwrap_or(Self::Day)
    }

    fn ch_bucket_expr(self) -> Option<&'static str> {
        Some(match self {
            Self::Total => return None,
            Self::Minute => "formatDateTime(toStartOfMinute(time), '%Y-%m-%dT%H:%i:%S.000Z', 'UTC')",
            Self::FiveMinutes => {
                "formatDateTime(toStartOfFiveMinutes(time), '%Y-%m-%dT%H:%i:%S.000Z', 'UTC')"
            }
            Self::FifteenMinutes => {
                "formatDateTime(toStartOfFifteenMinutes(time), '%Y-%m-%dT%H:%i:%S.000Z', 'UTC')"
            }
            Self::ThirtyMinutes => "formatDateTime(toStartOfInterval(time, INTERVAL 30 MINUTE), '%Y-%m-%dT%H:%i:%S.000Z', 'UTC')",
            Self::Hour => "formatDateTime(toStartOfHour(time), '%Y-%m-%dT%H:%i:%S.000Z', 'UTC')",
            Self::Day => "formatDateTime(toStartOfDay(time), '%Y-%m-%dT%H:%i:%S.000Z', 'UTC')",
        })
    }

    fn calendar_note(self) -> Option<String> {
        match self {
            Self::Day => Some("Each 1-day bucket is a UTC day, from midnight UTC.".to_string()),
            _ => None,
        }
    }
}

/// Compiled ClickHouse entity scope for one resource.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EntityScope {
    entity_ids: Vec<String>,
    entity_keys: Vec<String>,
    attribute_key: Option<&'static str>,
    attribute_values: Vec<String>,
}

impl EntityScope {
    fn to_ch_predicate(&self) -> Option<String> {
        let mut branches = Vec::new();
        if !self.entity_ids.is_empty() {
            let quoted: Vec<String> = self
                .entity_ids
                .iter()
                .map(|id| format!("'{}'", ch_escape(id)))
                .collect();
            branches.push(format!("primaryEntityId IN ({})", quoted.join(", ")));
        }
        if !self.entity_keys.is_empty() {
            let quoted: Vec<String> = self
                .entity_keys
                .iter()
                .map(|key| format!("'{}'", ch_escape(key)))
                .collect();
            branches.push(format!("hasAny(entityKeys, [{}])", quoted.join(", ")));
        }
        if let Some(attr_key) = self.attribute_key {
            if !self.attribute_values.is_empty() {
                let quoted: Vec<String> = self
                    .attribute_values
                    .iter()
                    .map(|val| format!("'{}'", ch_escape(val)))
                    .collect();
                branches.push(format!(
                    "attributes['{}'] IN ({})",
                    ch_escape(attr_key),
                    quoted.join(", ")
                ));
            }
        }
        if branches.is_empty() {
            None
        } else {
            Some(format!("({})", branches.join(" OR ")))
        }
    }
}

/// Scoped telemetry identity for one parent resource (`AIResourceTelemetryScope`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedResourceScope {
    entity_scope: Option<EntityScope>,
    attributes: BTreeMap<String, String>,
    note: String,
}

impl ResolvedResourceScope {
    /// Merges caller-supplied attribute filters with this resource's mandatory scope attributes.
    /// Scope attributes always win: overriding a scope attribute to another value is refused.
    fn merge_attributes(
        &self,
        caller: Option<&BTreeMap<String, String>>,
    ) -> Result<BTreeMap<String, String>, String> {
        let mut merged = caller.cloned().unwrap_or_default();
        for (key, scoped) in &self.attributes {
            if let Some(given) = merged.get(key) {
                if given != scoped {
                    return Err(format!(
                        "{key} is part of this resource's scope ({scoped}) and cannot be filtered to another value."
                    ));
                }
            }
            merged.insert(key.clone(), scoped.clone());
        }
        Ok(merged)
    }

    fn where_clauses(
        &self,
        caller_attributes: Option<&BTreeMap<String, String>>,
    ) -> Result<Vec<String>, String> {
        let attributes = self.merge_attributes(caller_attributes)?;
        let mut clauses = Vec::new();
        if let Some(entity_scope) = &self.entity_scope {
            let Some(pred) = entity_scope.to_ch_predicate() else {
                return Err(
                    "This resource's telemetry cannot be told from the rest. Nothing was read."
                        .to_string(),
                );
            };
            clauses.push(pred);
        } else if attributes.is_empty() {
            return Err(
                "This resource's telemetry cannot be told from the rest. Nothing was read."
                    .to_string(),
            );
        }
        for (key, val) in &attributes {
            clauses.push(format!(
                "attributes['{}'] = '{}'",
                ch_escape(key),
                ch_escape(val)
            ));
        }
        Ok(clauses)
    }
}

/// What columns a resource row supplies to scope resolution (explicit allowlist, never secrets).
#[derive(Debug, Clone, Default)]
struct ResourceRecord {
    identifier: Option<String>,
    cloud_resource_kind: Option<String>,
    cloud_platform: Option<String>,
    cloud_account_id: Option<String>,
    cloud_region: Option<String>,
    telemetry_attributes: Option<Value>,
    db_system: Option<String>,
    member_entity_keys: Option<Value>,
}

fn plain_pg_row<'a>(row: &'a PgRow, key: &str) -> Option<&'a Value> {
    let val = row.get(key)?;
    match val.as_object() {
        Some(obj) if obj.contains_key("_type") => obj.get("value"),
        _ => Some(val),
    }
}

fn row_str(row: &PgRow, key: &str) -> Option<String> {
    plain_pg_row(row, key)
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

async fn load_resource_record(
    pool: &PgPool,
    viewer: Option<(&PgService, &InteractionProps)>,
    project_id: Uuid,
    kind: &ResourceKind,
    resource_id: Uuid,
) -> Result<ResourceRecord, String> {
    let not_found = || "Resource not found or you do not have access to it.".to_string();

    // When running for a signed-in viewer, authorize & read the parent row through PgService so
    // label-scoped or blocked resources read as not found before touching ClickHouse.
    if let Some((service, props)) = viewer {
        let mut select = Map::from_iter([("_id".to_string(), json!(true))]);
        match kind.identity {
            Identity::Named { column, .. } => {
                select.insert(column.to_string(), json!(true));
            }
            Identity::Cloud => {
                for col in [
                    "cloudResourceKind",
                    "cloudPlatform",
                    "cloudAccountId",
                    "cloudRegion",
                    "telemetryAttributes",
                ] {
                    select.insert(col.to_string(), json!(true));
                }
            }
            Identity::Database => {
                select.insert("dbSystem".to_string(), json!(true));
            }
            Identity::Device => {}
        }
        let table = find_table(kind.table)
            .ok_or_else(|| format!("Unknown infrastructure table: {}", kind.table))?;
        let query = json!({
            "projectId": project_id.to_string(),
            "_id": resource_id.to_string(),
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let rows = service
            .find_by(table, query, Some(&select), None, 0, 1, props, false)
            .await
            .map_err(|err| err.to_string())?
            .rows;
        let Some(row) = rows.into_iter().next() else {
            return Err(not_found());
        };
        let mut record = match kind.identity {
            Identity::Named { column, .. } => ResourceRecord {
                identifier: row_str(&row, column),
                ..ResourceRecord::default()
            },
            Identity::Cloud => ResourceRecord {
                cloud_resource_kind: row_str(&row, "cloudResourceKind"),
                cloud_platform: row_str(&row, "cloudPlatform"),
                cloud_account_id: row_str(&row, "cloudAccountId"),
                cloud_region: row_str(&row, "cloudRegion"),
                telemetry_attributes: plain_pg_row(&row, "telemetryAttributes").cloned(),
                ..ResourceRecord::default()
            },
            Identity::Database => ResourceRecord {
                db_system: row_str(&row, "dbSystem"),
                ..ResourceRecord::default()
            },
            Identity::Device => ResourceRecord::default(),
        };
        // Server-side secondary memberEntityKeys for an already-authorized DatabaseServer row.
        if matches!(kind.identity, Identity::Database) {
            record.member_entity_keys = sqlx::query_scalar::<_, Option<Value>>(
                r#"SELECT "memberEntityKeys" FROM "DatabaseServer"
                   WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(resource_id)
            .fetch_optional(pool)
            .await
            .map_err(|err| format!("Failed to load DatabaseServer memberEntityKeys: {err}"))?
            .flatten();
        }
        return Ok(record);
    }

    match kind.identity {
        Identity::Named { column, .. } => {
            let sql = format!(
                r#"SELECT "{column}" AS ident FROM "{table}"
                   WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL"#,
                table = kind.table
            );
            let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(project_id)
                .bind(resource_id)
                .fetch_optional(pool)
                .await
                .map_err(|err| format!("Failed to read {}: {err}", kind.table))?
                .ok_or_else(not_found)?;
            let ident = row
                .try_get::<Option<String>, _>("ident")
                .ok()
                .flatten()
                .map(|s| js_trim(&s).to_string())
                .filter(|s| !s.is_empty());
            Ok(ResourceRecord {
                identifier: ident,
                ..ResourceRecord::default()
            })
        }
        Identity::Device => {
            let exists = sqlx::query_scalar::<_, bool>(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "NetworkDevice"
                       WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(project_id)
            .bind(resource_id)
            .fetch_one(pool)
            .await
            .map_err(|err| format!("Failed to read NetworkDevice: {err}"))?;
            if !exists {
                return Err(not_found());
            }
            Ok(ResourceRecord::default())
        }
        Identity::Database => {
            let row = sqlx::query(
                r#"SELECT "dbSystem", "memberEntityKeys" FROM "DatabaseServer"
                   WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(resource_id)
            .fetch_optional(pool)
            .await
            .map_err(|err| format!("Failed to read DatabaseServer: {err}"))?
            .ok_or_else(not_found)?;
            Ok(ResourceRecord {
                db_system: row
                    .try_get::<Option<String>, _>("dbSystem")
                    .ok()
                    .flatten()
                    .map(|s| js_trim(&s).to_string())
                    .filter(|s| !s.is_empty()),
                member_entity_keys: row
                    .try_get::<Option<Value>, _>("memberEntityKeys")
                    .ok()
                    .flatten(),
                ..ResourceRecord::default()
            })
        }
        Identity::Cloud => {
            let row = sqlx::query(
                r#"SELECT "cloudResourceKind", "cloudPlatform", "cloudAccountId", "cloudRegion", "telemetryAttributes"
                   FROM "CloudResource"
                   WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(resource_id)
            .fetch_optional(pool)
            .await
            .map_err(|err| format!("Failed to read CloudResource: {err}"))?
            .ok_or_else(not_found)?;
            let clean = |col: &str| {
                row.try_get::<Option<String>, _>(col)
                    .ok()
                    .flatten()
                    .map(|s| js_trim(&s).to_string())
                    .filter(|s| !s.is_empty())
            };
            Ok(ResourceRecord {
                cloud_resource_kind: clean("cloudResourceKind"),
                cloud_platform: clean("cloudPlatform"),
                cloud_account_id: clean("cloudAccountId"),
                cloud_region: clean("cloudRegion"),
                telemetry_attributes: row
                    .try_get::<Option<Value>, _>("telemetryAttributes")
                    .ok()
                    .flatten(),
                ..ResourceRecord::default()
            })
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

async fn resolve_database_entity_keys(
    pool: &PgPool,
    project_id: Uuid,
    resource_id: Uuid,
    record: &ResourceRecord,
) -> Result<Vec<String>, String> {
    let pid_str = project_id.to_string();
    let rid_str = resource_id.to_string();
    let mut keys = BTreeSet::new();
    keys.insert(key_for_database_server_row(&pid_str, &rid_str));

    let ep_rows = sqlx::query(
        r#"SELECT endpoint
           FROM "DatabaseServerEndpoint"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "databaseServerId" = $2
           ORDER BY "isPrimary" DESC, "createdAt" ASC"#,
    )
    .bind(project_id)
    .bind(resource_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to read DatabaseServerEndpoint: {err}"))?;
    for row in ep_rows {
        if let Ok(Some(ep)) = row.try_get::<Option<String>, _>("endpoint") {
            let trimmed = ep.trim();
            if !trimmed.is_empty() {
                if let Some(key) =
                    key_for_database_endpoint(&pid_str, trimmed, record.db_system.as_deref())
                {
                    keys.insert(key);
                }
            }
        }
    }
    if let Some(raw) = &record.member_entity_keys {
        for mk in extract_member_entity_keys(raw) {
            keys.insert(mk);
        }
    }
    Ok(keys.into_iter().collect())
}

fn build_resource_scope(
    project_id: &str,
    kind: &ResourceKind,
    resource_id: &str,
    record: &ResourceRecord,
    signal: Signal,
    database_keys: Vec<String>,
) -> Result<ResolvedResourceScope, String> {
    let mut note = SCOPE_NOTE.to_string();
    match kind.identity {
        Identity::Database => {
            note.push_str(" A database's telemetry is its own collector / Database Agent data plus everything carrying one of its endpoints or workload members: application database calls, and the logs and metrics of the pods and containers it runs as.");
            Ok(ResolvedResourceScope {
                entity_scope: Some(EntityScope {
                    entity_ids: vec![resource_id.to_string()],
                    entity_keys: database_keys,
                    attribute_key: None,
                    attribute_values: Vec::new(),
                }),
                attributes: BTreeMap::new(),
                note,
            })
        }
        Identity::Cloud => {
            if record.cloud_resource_kind.as_deref() == Some("resource") {
                let mut attrs = BTreeMap::new();
                if let Some(Value::Object(map)) = &record.telemetry_attributes {
                    for (k, v) in map {
                        if let Some(s) = v.as_str() {
                            if !s.is_empty() {
                                attrs.insert(k.clone(), s.to_string());
                            }
                        }
                    }
                }
                if attrs.is_empty() {
                    return Err(
                        "This cloud resource has no recorded metric attributes yet; its telemetry cannot be scoped safely."
                            .to_string(),
                    );
                }
                note.push_str(" A cloud resource discovered from cloud monitoring has the metrics its provider publishes about it (Azure Monitor, CloudWatch, Cloud Monitoring) - no logs or traces of its own.");
                return Ok(ResolvedResourceScope {
                    entity_scope: None,
                    attributes: attrs,
                    note,
                });
            }
            let mut attrs = BTreeMap::new();
            if let Some(p) = &record.cloud_platform {
                attrs.insert("resource.cloud.platform".to_string(), p.clone());
            }
            if let Some(a) = &record.cloud_account_id {
                attrs.insert("resource.cloud.account.id".to_string(), a.clone());
            }
            if let Some(r) = &record.cloud_region {
                attrs.insert("resource.cloud.region".to_string(), r.clone());
            }
            if !attrs.contains_key("resource.cloud.platform") {
                return Err(
                    "This cloud environment has no cloud platform identity yet; its telemetry cannot be scoped safely."
                        .to_string(),
                );
            }
            Ok(ResolvedResourceScope {
                entity_scope: None,
                attributes: attrs,
                note,
            })
        }
        Identity::Device => {
            if signal == Signal::Logs {
                let mut attrs = BTreeMap::new();
                attrs.insert("networkDevice.id".to_string(), resource_id.to_string());
                Ok(ResolvedResourceScope {
                    entity_scope: None,
                    attributes: attrs,
                    note,
                })
            } else {
                note.push_str(" Network metrics use the device's primary ID; traces are only spans explicitly assigned to that device.");
                Ok(ResolvedResourceScope {
                    entity_scope: Some(EntityScope {
                        entity_ids: vec![resource_id.to_string()],
                        entity_keys: Vec::new(),
                        attribute_key: None,
                        attribute_values: Vec::new(),
                    }),
                    attributes: BTreeMap::new(),
                    note,
                })
            }
        }
        Identity::Named {
            attribute_key,
            key_for,
            ..
        } => {
            let Some(identifier) = record.identifier.as_deref().filter(|s| !s.is_empty()) else {
                return Err(
                    "This resource has no telemetry identifier yet; its telemetry cannot be scoped safely."
                        .to_string(),
                );
            };
            let entity_keys = key_for
                .map(|f| vec![f(project_id, identifier)])
                .unwrap_or_default();
            let mut attributes = BTreeMap::new();
            if let Some(runtime) = kind.runtime {
                if signal == Signal::Traces {
                    note.push_str(" Traces match the host, as in the resource dashboard; they are not attributed to a particular container runtime.");
                } else {
                    attributes.insert(
                        "resource.container.runtime".to_string(),
                        runtime.to_string(),
                    );
                }
            }
            Ok(ResolvedResourceScope {
                entity_scope: Some(EntityScope {
                    entity_ids: vec![resource_id.to_string()],
                    entity_keys,
                    attribute_key: Some(attribute_key),
                    attribute_values: vec![identifier.to_string()],
                }),
                attributes,
                note,
            })
        }
    }
}

/// Parses & validates the `attributes` argument (`readAttributeFilter`).
fn parse_attribute_filter(
    args: &Map<String, Value>,
) -> Result<Option<BTreeMap<String, String>>, String> {
    let given = match args.get("attributes") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(map)) => map,
        Some(_) => {
            return Err(
                "attributes must be an object of attribute keys and values, e.g. {\"state\": \"idle\"}."
                    .to_string(),
            );
        }
    };
    let mut filter = BTreeMap::new();
    for (raw_key, raw_value) in given {
        let key = js_trim(raw_key);
        if key.is_empty() {
            continue;
        }
        if utf16_len(key) > MAX_ATTRIBUTE_KEY_LENGTH {
            return Err(format!(
                "Attribute key \"{}\u{2026}\" is longer than {MAX_ATTRIBUTE_KEY_LENGTH} characters.",
                utf16_slice(key, 0, 40)
            ));
        }
        let text = match raw_value {
            Value::String(text) => text.clone(),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(number) => number_to_js_string(number.as_f64().unwrap_or(f64::NAN)),
            _ => {
                return Err(format!(
                    "The value of attribute \"{key}\" must be a string, a number or a boolean."
                ));
            }
        };
        if utf16_len(&text) > MAX_ATTRIBUTE_VALUE_LENGTH {
            return Err(format!(
                "The value of attribute \"{key}\" is longer than {MAX_ATTRIBUTE_VALUE_LENGTH} characters."
            ));
        }
        filter.insert(key.to_owned(), text);
    }
    if filter.len() > MAX_ATTRIBUTE_FILTERS {
        return Err(format!(
            "At most {MAX_ATTRIBUTE_FILTERS} attribute filters are supported; {} were given.",
            filter.len()
        ));
    }
    Ok((!filter.is_empty()).then_some(filter))
}

/// Parses & validates the `groupBy` argument (`readGroupBy`).
fn parse_group_by(args: &Map<String, Value>) -> Result<Vec<String>, String> {
    let given: Vec<&Value> = match args.get("groupBy") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::String(text)) if text.is_empty() => return Ok(Vec::new()),
        Some(Value::Array(keys)) => keys.iter().collect(),
        Some(one) => vec![one],
    };
    let mut keys: Vec<String> = Vec::new();
    for raw_key in given {
        let Some(key) = raw_key.as_str().map(js_trim) else {
            return Err("groupBy must be a list of attribute keys, e.g. [\"state\"].".to_string());
        };
        if key.is_empty() || keys.iter().any(|known| known == key) {
            continue;
        }
        if utf16_len(key) > MAX_ATTRIBUTE_KEY_LENGTH {
            return Err(format!(
                "groupBy key \"{}\u{2026}\" is longer than {MAX_ATTRIBUTE_KEY_LENGTH} characters.",
                utf16_slice(key, 0, 40)
            ));
        }
        keys.push(key.to_owned());
    }
    if keys.len() > MAX_GROUP_BY_KEYS {
        return Err(format!(
            "groupBy takes at most {MAX_GROUP_BY_KEYS} attribute keys; {} were given.",
            keys.len()
        ));
    }
    Ok(keys)
}

type SplitMetric = (&'static str, &'static [&'static str], &'static str);

static SPLIT_METRICS: [SplitMetric; 16] = [
    ("system.cpu.utilization", &["state", "cpu.mode"], "One series per CPU state (user, system, idle, wait, ...). The states of a CPU add up to 1, so one average across them is always about 1 divided by the number of states, whatever the load. Busy CPU is user + system; idle near 0 means the CPUs are saturated."),
    ("system.cpu.time", &["state", "cpu.mode"], "CPU seconds spent in each state (user, system, idle, wait, ...), counted up since boot: compare how fast each state grows. Busy CPU is user + system."),
    ("system.memory.utilization", &["state", "system.memory.state"], "One series per memory state (used, free, cached, buffered, ...). The states add up to 1, so one average across them is always about 1 divided by the number of states. used is the memory in use."),
    ("system.memory.usage", &["state", "system.memory.state"], "Bytes in each memory state (used, free, cached, buffered, ...); the states add up to the host's memory. used is the memory in use."),
    ("system.filesystem.utilization", &["mountpoint", "system.filesystem.mountpoint"], "One series per mounted filesystem: the fullest one is the one that runs out. An average across them hides a full disk. Some system mounts (devfs, read-only snap images) always read full."),
    ("system.filesystem.usage", &["mountpoint", "system.filesystem.mountpoint", "state", "system.filesystem.state"], "Bytes per mounted filesystem and state (used, free, reserved): used and free of one mount add up to its size."),
    ("system.filesystem.inodes.usage", &["mountpoint", "system.filesystem.mountpoint", "state", "system.filesystem.state"], "Inodes per mounted filesystem and state (used, free): a mount out of inodes cannot create files even with bytes free."),
    ("system.paging.utilization", &["state", "system.paging.state"], "One series per swap state (used, free, cached); the states add up to 1. used is the swap in use."),
    ("system.paging.usage", &["state", "system.paging.state"], "Bytes of swap in each state (used, free, cached)."),
    ("system.processes.count", &["status", "system.process.status"], "Processes per status (running, sleeping, blocked, ...); the statuses add up to every process. Many running or blocked processes mean contention."),
    ("system.network.io", &["direction", "network.io.direction"], "Bytes received and transmitted, one series per direction, counted up since boot: compare how fast each grows."),
    ("system.network.packets", &["direction", "network.io.direction"], "Packets received and transmitted, one series per direction, counted up since boot."),
    ("system.network.errors", &["direction", "network.io.direction"], "Network errors on receive and on transmit, one series per direction, counted up since boot."),
    ("system.network.dropped", &["direction", "network.io.direction"], "Packets dropped on receive and on transmit, one series per direction, counted up since boot."),
    ("system.disk.io", &["direction", "disk.io.direction"], "Bytes read and written, one series per direction, counted up since boot."),
    ("system.disk.operations", &["direction", "disk.io.direction"], "Read and write operations, one series per direction, counted up since boot."),
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ReadPlan {
    group_by: Vec<String>,
    note: String,
}

fn plan_metric_read(
    metric: &str,
    filter: Option<&BTreeMap<String, String>>,
    group_by: Vec<String>,
) -> ReadPlan {
    let Some((name, split_by, meaning)) = SPLIT_METRICS.iter().find(|(name, ..)| *name == metric)
    else {
        return ReadPlan {
            group_by,
            note: String::new(),
        };
    };
    let key = split_by[0];
    let is_decided = split_by.iter().any(|key| {
        group_by.iter().any(|named| named == key)
            || filter.is_some_and(|filter| filter.contains_key(*key))
    });
    if is_decided {
        return ReadPlan {
            group_by,
            note: (*meaning).to_owned(),
        };
    }
    if group_by.is_empty() {
        return ReadPlan {
            group_by: split_by.iter().map(|key| (*key).to_owned()).collect(),
            note: format!(
                "{name} is reported once per {key}, so it was read one series per {key}: {meaning}"
            ),
        };
    }
    ReadPlan {
        group_by,
        note: format!("Warning: {name} is reported once per {key}, and this read did not split it, so each series averages every {key} - add \"{key}\" to groupBy, or filter attributes on one {key}. {meaning}"),
    }
}

const COUNT_AGGREGATIONS: [&str; 2] = ["total", "count"];
const AMOUNT_AGGREGATIONS: [&str; 4] = ["average", "minimum", "maximum", "total"];

struct SummedType {
    arm_type: &'static str,
    label: &'static str,
    each: &'static str,
    one: &'static str,
    all: &'static str,
    counts: &'static [&'static str],
    amounts: &'static [&'static str],
}

static SUMMED_TYPES: [SummedType; 3] = [
    SummedType {
        arm_type: "Microsoft.ServiceBus/namespaces",
        label: "Service Bus Namespace",
        each: "queue and topic",
        one: "queue",
        all: "queues and topics",
        counts: &[
            "IncomingMessages",
            "OutgoingMessages",
            "CompleteMessage",
            "AbandonMessage",
            "IncomingRequests",
            "SuccessfulRequests",
            "ServerErrors",
            "UserErrors",
            "ThrottledRequests",
            "IncomingBytes",
            "OutgoingBytes",
            "ConnectionsOpened",
            "ConnectionsClosed",
        ],
        amounts: &[
            "ActiveMessages",
            "DeadletteredMessages",
            "ScheduledMessages",
            "Messages",
            "Size",
        ],
    },
    SummedType {
        arm_type: "Microsoft.EventHub/namespaces",
        label: "Event Hubs Namespace",
        each: "event hub",
        one: "event hub",
        all: "event hubs",
        counts: &[
            "IncomingMessages",
            "OutgoingMessages",
            "IncomingRequests",
            "SuccessfulRequests",
            "ServerErrors",
            "UserErrors",
            "QuotaExceededErrors",
            "ThrottledRequests",
            "IncomingBytes",
            "OutgoingBytes",
            "CapturedMessages",
            "CapturedBytes",
            "ConnectionsOpened",
            "ConnectionsClosed",
        ],
        amounts: &["Size", "CaptureBacklog"],
    },
    SummedType {
        arm_type: "Microsoft.App/containerApps",
        label: "Container App",
        each: "status code category",
        one: "status code category",
        all: "status code categories",
        counts: &["Requests"],
        amounts: &[],
    },
];

fn parse_azure_resource_id(id: &str) -> Option<(String, String)> {
    let segments: Vec<&str> = js_trim(id).split('/').filter(|s| !s.is_empty()).collect();
    if !segments.first()?.eq_ignore_ascii_case("subscriptions") || segments.len() < 2 {
        return None;
    }
    let providers = segments
        .iter()
        .enumerate()
        .skip(2)
        .filter(|(_, segment)| segment.eq_ignore_ascii_case("providers"))
        .map(|(at, _)| at)
        .next_back()?;
    let namespace = segments.get(providers + 1)?;
    let pairs = segments.get(providers + 2..)?;
    if pairs.len() < 2 || pairs.len() % 2 != 0 {
        return None;
    }
    let types: Vec<&str> = pairs.iter().step_by(2).copied().collect();
    let names: Vec<&str> = pairs.iter().skip(1).step_by(2).copied().collect();
    Some((format!("{namespace}/{}", types.join("/")), names.join("/")))
}

fn azure_metric_adds_up(resource: &SummedType, metric: &str, interval: Interval) -> bool {
    let stored = js_trim(metric).to_lowercase();
    let is_one_of = |metrics: &[&str], aggregations: &[&str]| {
        metrics.iter().any(|name| {
            aggregations
                .iter()
                .any(|aggregation| stored == format!("azure_{name}_{aggregation}").to_lowercase())
        })
    };
    is_one_of(resource.counts, &COUNT_AGGREGATIONS)
        || (interval == Interval::Minute && is_one_of(resource.amounts, &AMOUNT_AGGREGATIONS))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ReadAggregation {
    aggregation: String,
    explanation: String,
}

fn choose_cloud_resource_aggregation(
    requested: Option<&str>,
    metric: &str,
    attributes: &BTreeMap<String, String>,
    interval: Interval,
) -> ReadAggregation {
    let resource = attributes
        .get(AZURE_RESOURCE_ID_ATTRIBUTE)
        .and_then(|id| parse_azure_resource_id(id))
        .and_then(|(arm_type, name)| {
            SUMMED_TYPES
                .iter()
                .find(|summed| summed.arm_type.eq_ignore_ascii_case(&arm_type))
                .map(|summed| (summed, name))
        });
    let sums = resource
        .as_ref()
        .is_some_and(|(resource, _)| azure_metric_adds_up(resource, metric, interval));
    let aggregation = requested
        .unwrap_or(if sums { "Sum" } else { "Avg" })
        .to_owned();
    let Some((resource, name)) =
        resource.filter(|(resource, _)| azure_metric_adds_up(resource, metric, Interval::Minute))
    else {
        return ReadAggregation {
            aggregation,
            explanation: String::new(),
        };
    };
    let subject = format!("the {} {}", resource.label, Value::String(name));
    let parts = format!("{subject}'s {}", resource.all);
    let (each, one) = (resource.each, resource.one);
    let explanation = match (sums, aggregation.as_str(), requested) {
        (true, "Sum", Some(_)) => String::new(),
        (true, "Sum", None) => format!("Read with Sum: {subject} reports {metric} once per {each}, and their Sum is its own total, the number its Metrics tab shows (their Avg would be the average {one})."),
        (true, "Avg", _) => format!("Avg is the average of {parts}, each a series of its own, not {subject}'s own number: its total, the number its Metrics tab shows, is their Sum - read it with aggregationType Sum."),
        (true, other, _) => format!("{other} is taken over {parts}, each a series of its own; {subject}'s own total, the number its Metrics tab shows, is their Sum."),
        (false, "Sum", _) => format!("A Sum in {} intervals adds up several minutes of every one of {parts}: no amount {subject} ever held. Its total is the Sum of a read made by the minute: a shorter window, read as a trend.", interval.name()),
        (false, other, _) => format!("{other} of {parts}: {metric} adds up across them only a minute at a time, and this read's {} intervals hold several minutes of each. For {subject}'s total, read a window short enough to be read by the minute, with aggregationType Sum.", interval.name()),
    };
    ReadAggregation {
        aggregation,
        explanation,
    }
}

fn aggregation_sql(name: &str) -> Option<&'static str> {
    Some(match name {
        "Avg" => "avg(value)",
        "Min" => "min(value)",
        "Max" => "max(value)",
        "Sum" => "sum(value)",
        "Count" => "count()",
        "P50" => "quantile(0.50)(value)",
        "P75" => "quantile(0.75)(value)",
        "P90" => "quantile(0.90)(value)",
        "P95" => "quantile(0.95)(value)",
        "P99" => "quantile(0.99)(value)",
        _ => return None,
    })
}

fn ch_escape(raw: &str) -> String {
    ou_db_ch::escape_clickhouse_string(raw)
}

fn json_f64(value: Option<&Value>) -> Option<f64> {
    let val = value?;
    let parsed = match val {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }?;
    parsed.is_finite().then_some(parsed)
}

fn json_u64(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_f64().map(|f| f.max(0.0) as u64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn short_number(value: Option<f64>) -> String {
    let Some(value) = value.filter(|v| v.is_finite()) else {
        return "no data".to_owned();
    };
    let rounded = format!("{value:.3e}").parse().unwrap_or(value);
    number_to_js_string(rounded)
}

fn sentences<const N: usize>(all: [String; N]) -> String {
    let parts: Vec<String> = all.into_iter().filter(|s| !s.is_empty()).collect();
    parts.join(" ")
}

#[derive(Debug, Clone)]
struct MetricSeries {
    attributes: Vec<String>,
    label: String,
    points: Vec<(String, Option<f64>)>,
}

impl MetricSeries {
    fn values(&self) -> impl Iterator<Item = f64> + '_ {
        self.points.iter().filter_map(|(_, v)| *v)
    }

    fn peak(&self) -> Option<f64> {
        self.values().reduce(f64::max)
    }

    fn row(&self) -> Row {
        let latest = self.values().last();
        if self.points.len() <= 1 {
            return vec![
                ("series", json!(self.label)),
                ("value", json!(short_number(latest))),
            ];
        }
        let count = self.values().count();
        let average = (count > 0).then(|| self.values().sum::<f64>() / count as f64);
        let trend: Vec<String> = self
            .points
            .iter()
            .map(|(_, val)| match val {
                Some(_) => short_number(*val),
                None => TREND_GAP.to_owned(),
            })
            .collect();
        vec![
            ("series", json!(self.label)),
            ("min", json!(short_number(self.values().reduce(f64::min)))),
            ("avg", json!(short_number(average))),
            ("max", json!(short_number(self.peak()))),
            ("latest", json!(short_number(latest))),
            ("trend", json!(trend.join(" "))),
        ]
    }
}

fn build_grouped_series(
    rows: &[Value],
    group_by: &[String],
    default_timestamp: &str,
) -> (Vec<MetricSeries>, usize) {
    let mut series_list: Vec<MetricSeries> = Vec::new();
    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let ts = obj
            .get("bucket")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_timestamp)
            .to_string();
        let attrs: Vec<String> = (0..group_by.len())
            .map(|i| {
                let key = format!("g{i}");
                match obj.get(&key) {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(s)) => s.clone(),
                    Some(other) => other.to_string(),
                }
            })
            .collect();
        let cnt = json_u64(obj.get("cnt"));
        let val = if cnt > 0 {
            json_f64(obj.get("val"))
        } else {
            None
        };
        let point = (ts, val);
        if let Some(existing) = series_list.iter_mut().find(|s| s.attributes == attrs) {
            existing.points.push(point);
        } else {
            let named: Vec<String> = group_by
                .iter()
                .zip(&attrs)
                .filter(|(_, value)| !value.is_empty())
                .map(|(key, value)| format!("{key}={value}"))
                .collect();
            let label = if named.is_empty() {
                "(no value)".to_owned()
            } else {
                named.join(", ")
            };
            series_list.push(MetricSeries {
                attributes: attrs,
                label,
                points: vec![point],
            });
        }
    }
    for s in &mut series_list {
        s.points.sort_by(|a, b| a.0.cmp(&b.0));
    }
    series_list.sort_by(|a, b| {
        let peak = |s: &MetricSeries| s.peak().unwrap_or(f64::NEG_INFINITY);
        peak(b)
            .partial_cmp(&peak(a))
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.label.cmp(&b.label))
    });
    let total = series_list.len();
    series_list.truncate(MAX_SERIES);
    (series_list, total)
}

fn describe_grouped_read(
    shown: usize,
    total: usize,
    is_cut: bool,
    group_by: &[String],
    interval: Interval,
    window: TimeRange,
) -> String {
    let by = group_by.join(", ");
    if shown == 0 {
        return format!(
            "No data points matched, so there is no series by {by}. Missing data is not evidence of health."
        );
    }
    let mut said = format!("{shown} series by {by}, the highest peak first.");
    if total > shown {
        said.push_str(&format!(
            " {total} matched; these are the {shown} with the highest peak - filter attributes to see the others."
        ));
    }
    said.push_str(&match interval {
        Interval::Total => " Each value covers the whole window.".to_owned(),
        interval => format!(
            " Each trend lists one value per {} bucket from {}, oldest first ({TREND_GAP} = no data in that bucket).",
            interval.words(),
            iso(window.start)
        ),
    });
    if is_cut && total <= shown {
        said.push_str(
            " The read reached its row limit, so some buckets may be missing: use a shorter window.",
        );
    }
    said
}

/// Executes `query_resource_telemetry` against PostgreSQL (resource lookup & secondary
/// memberships) and ClickHouse (via `run_ch`, so project telemetry scopes and company AI chat
/// privacy filters always apply).
pub async fn execute<F, Fut>(
    pool: &PgPool,
    viewer: Option<(&PgService, &InteractionProps)>,
    project_id: Uuid,
    args: &Map<String, Value>,
    now: DateTime<Utc>,
    run_ch: F,
) -> Result<ToolExecutionOutcome, String>
where
    F: Fn(ChSelectQuery) -> Fut,
    Fut: Future<Output = Result<Vec<Value>, String>>,
{
    let kind = arg_string(args, "resourceType")
        .and_then(find_resource_kind)
        .ok_or_else(|| "resourceType must be a supported infrastructure model name.".to_string())?;
    let resource_id_str = arg_string(args, "resourceId")
        .filter(|id| parse_node_uuid(id).is_some())
        .ok_or_else(|| {
            "resourceId must be a valid OneUptime UUID. Resolve names with query_telemetry_resources."
                .to_string()
        })?;
    let resource_id = parse_node_uuid(resource_id_str).ok_or_else(|| {
        "resourceId must be a valid OneUptime UUID. Resolve names with query_telemetry_resources."
            .to_string()
    })?;
    let signal = Signal::parse(args)?;
    let window = arg_time_range(args, now, 1, 30)?;
    let limit = usize::try_from(arg_number(args, "limit", 20, 1, 50)).unwrap_or(20);

    let record = load_resource_record(pool, viewer, project_id, kind, resource_id).await?;
    let database_keys = if matches!(kind.identity, Identity::Database) {
        resolve_database_entity_keys(pool, project_id, resource_id, &record).await?
    } else {
        Vec::new()
    };
    let pid_str = project_id.to_string();
    let scope = build_resource_scope(
        &pid_str,
        kind,
        resource_id_str,
        &record,
        signal,
        database_keys,
    )?;

    let window_text = format!("{} \u{2013} {}", iso(window.start), iso(window.end));
    let base_note = format!("{} Requested window: {window_text}.", scope.note);

    match signal {
        Signal::Metrics => execute_metrics(&scope, args, window, limit, &base_note, &run_ch).await,
        Signal::Logs => execute_logs(&scope, args, window, &base_note, &run_ch).await,
        Signal::Traces => execute_traces(&scope, args, window, limit, &base_note, &run_ch).await,
    }
}

async fn execute_metrics<F, Fut>(
    scope: &ResolvedResourceScope,
    args: &Map<String, Value>,
    window: TimeRange,
    limit: usize,
    base_note: &str,
    run_ch: &F,
) -> Result<ToolExecutionOutcome, String>
where
    F: Fn(ChSelectQuery) -> Fut,
    Fut: Future<Output = Result<Vec<Value>, String>>,
{
    let metric_name = arg_string(args, "metricName");
    let requested_agg = arg_string(args, "aggregationType");
    if let Some(agg) = requested_agg {
        if aggregation_sql(agg).is_none() {
            return Err("Invalid aggregationType.".to_string());
        }
    }
    let mode = arg_string(args, "mode").unwrap_or("trend");
    if mode != "trend" && mode != "summary" {
        return Err("mode must be trend or summary.".to_string());
    }
    let caller_attrs = parse_attribute_filter(args)?;
    let caller_group_by = parse_group_by(args)?;
    if !caller_group_by.is_empty() && metric_name.is_none() {
        return Err(
            "groupBy needs a metricName. Omit both first to discover the metric names this resource reports."
                .to_string(),
        );
    }

    let merged_attrs = scope.merge_attributes(caller_attrs.as_ref())?;
    let scope_clauses = scope.where_clauses(caller_attrs.as_ref())?;
    let start_iso = iso(window.start);
    let end_iso = iso(window.end);

    let mut base_where = vec![
        format!("time >= parseDateTime64BestEffort('{start_iso}')"),
        format!("time <= parseDateTime64BestEffort('{end_iso}')"),
    ];
    base_where.extend(scope_clauses);

    // 1. Metric discovery when metricName is omitted.
    let Some(name) = metric_name else {
        let query = ChSelectQuery::new(
            "name, count() AS observationCount",
            "MetricItemV3",
            base_where,
            format!("GROUP BY name ORDER BY name ASC LIMIT {limit}"),
        );
        let ch_rows = run_ch(query).await?;
        let rows: Vec<Row> = ch_rows
            .iter()
            .filter_map(Value::as_object)
            .map(|row| {
                vec![
                    (
                        "metricName",
                        row.get("name").cloned().unwrap_or(Value::Null),
                    ),
                    (
                        "observationCount",
                        json!(json_u64(row.get("observationCount"))),
                    ),
                ]
            })
            .collect();
        let is_cut = rows.len() >= limit;
        let serialized = serialize_rows(&rows, HIDE_ALL);
        let note = sentences([
            base_note.to_string(),
            "Names are observed in this resource/window; an empty result does not prove that the resource exports no metrics.".to_string(),
            if is_cut {
                "Result limit reached or query truncated; do not treat this as complete."
                    .to_string()
            } else {
                String::new()
            },
        ]);
        return Ok(ToolExecutionOutcome {
            success: true,
            text: format!("{}\n{note}", serialized.text),
            row_count: Some(serialized.row_count),
            error_message: None,
            details: None,
        });
    };

    base_where.push(format!("name = '{}'", ch_escape(name)));
    let plan = plan_metric_read(name, caller_attrs.as_ref(), caller_group_by);
    let interval = match mode {
        "summary" => Interval::Total,
        _ => Interval::for_trend(window),
    };
    let chosen = choose_cloud_resource_aggregation(requested_agg, name, &merged_attrs, interval);
    let agg_sql = aggregation_sql(&chosen.aggregation)
        .ok_or_else(|| "Invalid aggregationType.".to_string())?;

    // 2. Grouped metric series (explicit groupBy OR auto-split host metric).
    if !plan.group_by.is_empty() {
        let attr_selects: Vec<String> = plan
            .group_by
            .iter()
            .enumerate()
            .map(|(i, key)| format!("attributes['{}'] AS g{i}", ch_escape(key)))
            .collect();
        let attr_groups: Vec<String> = (0..plan.group_by.len()).map(|i| format!("g{i}")).collect();
        let query = match interval.ch_bucket_expr() {
            Some(bucket_expr) => ChSelectQuery::new(
                format!(
                    "{bucket_expr} AS bucket, {}, {agg_sql} AS val, count() AS cnt",
                    attr_selects.join(", ")
                ),
                "MetricItemV3",
                base_where,
                format!(
                    "GROUP BY bucket, {} ORDER BY bucket ASC LIMIT {MAX_GROUPED_SQL_ROWS}",
                    attr_groups.join(", ")
                ),
            ),
            None => ChSelectQuery::new(
                format!(
                    "{}, {agg_sql} AS val, count() AS cnt",
                    attr_selects.join(", ")
                ),
                "MetricItemV3",
                base_where,
                format!(
                    "GROUP BY {} HAVING count() > 0 LIMIT {MAX_GROUPED_SQL_ROWS}",
                    attr_groups.join(", ")
                ),
            ),
        };
        let ch_rows = run_ch(query).await?;
        let hit_limit = ch_rows.len() >= MAX_GROUPED_SQL_ROWS;
        let (series, total) = build_grouped_series(&ch_rows, &plan.group_by, &start_iso);
        let is_cut = total > series.len() || hit_limit;
        let rows: Vec<Row> = series.iter().map(MetricSeries::row).collect();
        let serialized = serialize_rows(&rows, HIDE_ALL);
        let note = sentences([
            base_note.to_string(),
            format!("Metric {}; {mode}.", chosen.aggregation),
            chosen.explanation,
            plan.note,
            describe_grouped_read(
                series.len(),
                total,
                is_cut,
                &plan.group_by,
                interval,
                window,
            ),
            interval.calendar_note().unwrap_or_default(),
            COUNTERS_NOTE.to_string(),
        ]);
        return Ok(ToolExecutionOutcome {
            success: true,
            text: format!("{}\n{note}", serialized.text),
            row_count: Some(serialized.row_count),
            error_message: None,
            details: None,
        });
    }

    // 3. Ungrouped metric trend or whole-window summary.
    let query = match interval.ch_bucket_expr() {
        Some(bucket_expr) => ChSelectQuery::new(
            format!("{bucket_expr} AS bucket, {agg_sql} AS val, count() AS cnt"),
            "MetricItemV3",
            base_where,
            "GROUP BY bucket ORDER BY bucket ASC LIMIT 50",
        ),
        None => ChSelectQuery::new(
            format!("{agg_sql} AS val, count() AS cnt"),
            "MetricItemV3",
            base_where,
            "HAVING count() > 0",
        ),
    };
    let ch_rows = run_ch(query).await?;
    let rows: Vec<Row> = ch_rows
        .iter()
        .filter_map(Value::as_object)
        .map(|row| {
            let ts = row
                .get("bucket")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&start_iso);
            let cnt = json_u64(row.get("cnt"));
            let val = if cnt > 0 {
                json_f64(row.get("val"))
            } else {
                None
            };
            let mut point: Row = vec![
                ("timestamp", json!(ts)),
                ("value", json!(val)),
                ("observationCount", json!(cnt)),
            ];
            if val.is_none() {
                point.push((
                    "status",
                    json!(if cnt == 0 {
                        "no observations"
                    } else {
                        "aggregate unavailable"
                    }),
                ));
            }
            point
        })
        .collect();
    let is_cut = interval != Interval::Total && rows.len() >= 50;
    let serialized = serialize_rows(&rows, HIDE_ALL);
    let note = sentences([
        base_note.to_string(),
        format!(
            "Metric {}; {mode}; interval {}.",
            chosen.aggregation,
            interval.name()
        ),
        chosen.explanation,
        COUNTERS_NOTE.to_string(),
        plan.note,
        interval.calendar_note().unwrap_or_default(),
        if is_cut {
            "Result limit reached or query truncated; do not treat this as complete.".to_string()
        } else {
            String::new()
        },
    ]);
    Ok(ToolExecutionOutcome {
        success: true,
        text: format!("{}\n{note}", serialized.text),
        row_count: Some(serialized.row_count),
        error_message: None,
        details: None,
    })
}

async fn execute_logs<F, Fut>(
    scope: &ResolvedResourceScope,
    args: &Map<String, Value>,
    window: TimeRange,
    base_note: &str,
    run_ch: &F,
) -> Result<ToolExecutionOutcome, String>
where
    F: Fn(ChSelectQuery) -> Fut,
    Fut: Future<Output = Result<Vec<Value>, String>>,
{
    let scope_clauses = scope.where_clauses(None)?;
    let start_ms = window.start.timestamp_millis();
    let end_ms = window.end.timestamp_millis();
    let eff_start_ms = start_ms.div_euclid(60_000) * 60_000;
    let eff_end_ms = ((end_ms + 59_999).div_euclid(60_000)) * 60_000;
    let eff_start = DateTime::<Utc>::from_timestamp_millis(eff_start_ms).unwrap_or(window.start);
    let eff_end = DateTime::<Utc>::from_timestamp_millis(eff_end_ms).unwrap_or(window.end);

    let bucket_minutes = ((window.minutes() / MAX_LOG_BUCKETS).ceil().max(1.0)) as i64;
    let start_iso = iso(window.start);
    let end_iso = iso(window.end);

    let mut where_clauses = vec![
        format!("time >= parseDateTime64BestEffort('{start_iso}')"),
        format!("time <= parseDateTime64BestEffort('{end_iso}')"),
    ];
    where_clauses.extend(scope_clauses);
    if let Some(severity) = arg_string(args, "severityText") {
        where_clauses.push(format!("severityText = '{}'", ch_escape(severity)));
    }

    // Only severity volume counts are ever selected — never raw log body/messages.
    let query = ChSelectQuery::new(
        format!(
            "formatDateTime(toStartOfInterval(time, INTERVAL {bucket_minutes} MINUTE), '%Y-%m-%dT%H:%i:%S.000Z', 'UTC') AS bucket, severityText AS severity, count() AS cnt"
        ),
        "LogItemV3",
        where_clauses,
        "GROUP BY bucket, severity ORDER BY bucket ASC, severity ASC LIMIT 10000",
    );
    let ch_rows = run_ch(query).await?;

    let mut by_time: BTreeMap<String, Vec<(String, u64)>> = BTreeMap::new();
    for row in &ch_rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let bucket = obj
            .get("bucket")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let sev = obj
            .get("severity")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Unspecified")
            .to_string();
        let cnt = json_u64(obj.get("cnt"));
        by_time.entry(bucket).or_default().push((sev, cnt));
    }
    let rows: Vec<Row> = by_time
        .into_iter()
        .map(|(time, mut severities)| {
            severities.sort_by(|a, b| a.0.cmp(&b.0));
            let sev_values: Vec<Value> = severities
                .into_iter()
                .map(|(severity, count)| json!({ "severity": severity, "count": count }))
                .collect();
            vec![("time", json!(time)), ("severities", json!(sev_values))]
        })
        .collect();

    let serialized = serialize_rows(&rows, HIDE_ALL);
    let note = format!(
        "{base_note} Log histogram includes whole boundary minutes: {} (inclusive) \u{2013} {} (exclusive). Counts are log records by severity, not raw messages or unique failures.",
        iso(eff_start),
        iso(eff_end),
    );
    Ok(ToolExecutionOutcome {
        success: true,
        text: format!("{}\n{note}", serialized.text),
        row_count: Some(serialized.row_count),
        error_message: None,
        details: None,
    })
}

async fn execute_traces<F, Fut>(
    scope: &ResolvedResourceScope,
    args: &Map<String, Value>,
    window: TimeRange,
    limit: usize,
    base_note: &str,
    run_ch: &F,
) -> Result<ToolExecutionOutcome, String>
where
    F: Fn(ChSelectQuery) -> Fut,
    Fut: Future<Output = Result<Vec<Value>, String>>,
{
    let scope_clauses = scope.where_clauses(None)?;
    let start_iso = iso(window.start);
    let end_iso = iso(window.end);

    let mut where_clauses = vec![
        format!("startTime >= parseDateTime64BestEffort('{start_iso}')"),
        format!("startTime <= parseDateTime64BestEffort('{end_iso}')"),
    ];
    where_clauses.extend(scope_clauses);
    if arg_boolean(args, "rootOnly") == Some(true) {
        where_clauses.push("isRootSpan = true".to_string());
    }

    let query = ChSelectQuery::new(
        "name, count() AS cnt, countIf(statusCode = 2) AS errorCount, avg(durationUnixNano) / 1000000.0 AS avgMs, quantile(0.50)(durationUnixNano) / 1000000.0 AS p50Ms, quantile(0.95)(durationUnixNano) / 1000000.0 AS p95Ms, quantile(0.99)(durationUnixNano) / 1000000.0 AS p99Ms",
        "SpanItemV3",
        where_clauses,
        format!("GROUP BY name ORDER BY cnt DESC, name ASC LIMIT {limit}"),
    );
    let ch_rows = run_ch(query).await?;
    let rows: Vec<Row> = ch_rows
        .iter()
        .filter_map(Value::as_object)
        .map(|row| {
            let cnt = json_u64(row.get("cnt"));
            let err_cnt = json_u64(row.get("errorCount"));
            let ms = |key: &str| {
                if cnt > 0 {
                    json!(json_f64(row.get(key)).map(round2))
                } else {
                    Value::Null
                }
            };
            vec![
                ("operation", row.get("name").cloned().unwrap_or(Value::Null)),
                ("spanCount", json!(cnt)),
                ("errorSpanCount", json!(err_cnt)),
                ("avgMs", ms("avgMs")),
                ("p50Ms", ms("p50Ms")),
                ("p95Ms", ms("p95Ms")),
                ("p99Ms", ms("p99Ms")),
            ]
        })
        .collect();
    let is_cut = rows.len() >= limit;
    let serialized = serialize_rows(&rows, HIDE_ALL);
    let note = sentences([
        base_note.to_string(),
        "Counts are spans, not unique requests. Operations ranked by span volume (the analytics table ordering), not error rate.".to_string(),
        if is_cut {
            "Operation limit reached; this is a partial ranking, not the resource total."
                .to_string()
        } else {
            String::new()
        },
    ]);
    Ok(ToolExecutionOutcome {
        success: true,
        text: format!("{}\n{note}", serialized.text),
        row_count: Some(serialized.row_count),
        error_message: None,
        details: None,
    })
}

/// Ensures every resource kind in [`RESOURCE_KINDS`] matches a real PostgreSQL table.
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    const PROJECT_ID: &str = "11111111-1111-4111-8111-111111111111";
    const RESOURCE_ID: &str = "22222222-2222-4222-8222-222222222222";

    #[test]
    fn every_resource_kind_is_a_known_table_with_expected_scope_behavior() -> Result<(), String> {
        for kind in &RESOURCE_KINDS {
            assert!(
                ou_db_pg::find_table(kind.table).is_some(),
                "unknown table {}",
                kind.table
            );
            assert!(find_resource_kind(kind.table).is_some());
        }
        assert!(find_resource_kind("Toaster").is_none());

        let docker = find_resource_kind("DockerHost").ok_or("DockerHost")?;
        let record = ResourceRecord {
            identifier: Some("web-1".to_string()),
            ..ResourceRecord::default()
        };
        let metrics_scope = build_resource_scope(
            PROJECT_ID,
            docker,
            RESOURCE_ID,
            &record,
            Signal::Metrics,
            Vec::new(),
        )?;
        assert_eq!(
            metrics_scope
                .attributes
                .get("resource.container.runtime")
                .map(String::as_str),
            Some("docker")
        );
        let traces_scope = build_resource_scope(
            PROJECT_ID,
            docker,
            RESOURCE_ID,
            &record,
            Signal::Traces,
            Vec::new(),
        )?;
        assert!(traces_scope.attributes.is_empty());
        assert!(traces_scope
            .note
            .contains("not attributed to a particular container runtime"));

        // Caller cannot override scope attribute to another value.
        let mut override_attempt = BTreeMap::new();
        override_attempt.insert(
            "resource.container.runtime".to_string(),
            "podman".to_string(),
        );
        let err = metrics_scope
            .merge_attributes(Some(&override_attempt))
            .err();
        assert_eq!(
            err.as_deref(),
            Some("resource.container.runtime is part of this resource's scope (docker) and cannot be filtered to another value.")
        );
        Ok(())
    }

    #[test]
    fn missing_resource_identifiers_fail_closed() {
        let host = find_resource_kind("Host");
        assert!(host.is_some());
        if let Some(host) = host {
            let err = build_resource_scope(
                PROJECT_ID,
                host,
                RESOURCE_ID,
                &ResourceRecord::default(),
                Signal::Metrics,
                Vec::new(),
            )
            .err();
            assert_eq!(
                err.as_deref(),
                Some("This resource has no telemetry identifier yet; its telemetry cannot be scoped safely.")
            );
        }

        if let Some(cloud) = find_resource_kind("CloudResource") {
            let err = build_resource_scope(
                PROJECT_ID,
                cloud,
                RESOURCE_ID,
                &ResourceRecord {
                    cloud_resource_kind: Some("resource".to_string()),
                    ..ResourceRecord::default()
                },
                Signal::Metrics,
                Vec::new(),
            )
            .err();
            assert_eq!(
                err.as_deref(),
                Some("This cloud resource has no recorded metric attributes yet; its telemetry cannot be scoped safely.")
            );
        }
    }

    #[test]
    fn host_split_metrics_and_azure_sum_defaults_match_node() {
        let cpu = plan_metric_read("system.cpu.utilization", None, Vec::new());
        assert_eq!(cpu.group_by, ["state", "cpu.mode"]);
        assert!(cpu.note.contains("reported once per state"));

        let mut filter = BTreeMap::new();
        filter.insert("state".to_string(), "user".to_string());
        let filtered = plan_metric_read("system.cpu.utilization", Some(&filter), Vec::new());
        assert!(filtered.group_by.is_empty());

        let mut azure_attrs = BTreeMap::new();
        azure_attrs.insert(
            AZURE_RESOURCE_ID_ATTRIBUTE.to_string(),
            "/subscriptions/s1/resourceGroups/shop/providers/Microsoft.ServiceBus/namespaces/orders"
                .to_string(),
        );
        let chosen = choose_cloud_resource_aggregation(
            None,
            "azure_incomingmessages_total",
            &azure_attrs,
            Interval::Hour,
        );
        assert_eq!(chosen.aggregation, "Sum");
        assert!(chosen.explanation.contains("Service Bus Namespace"));
    }

    #[test]
    fn trend_interval_stays_within_49_buckets() {
        let now = Utc::now();
        for hours in [1_i64, 3, 24, 72, 24 * 7, 24 * 30] {
            let window = TimeRange {
                start: now - Duration::hours(hours),
                end: now,
            };
            let interval = Interval::for_trend(window);
            assert!(
                interval.buckets_in(window) <= MAX_TREND_BUCKETS,
                "hours={hours} interval={interval:?} buckets={}",
                interval.buckets_in(window)
            );
        }
    }

    #[test]
    fn interval_aggregation_azure_and_parsing_edges_cover_all_variants() {
        let now = Utc::now();
        let win = TimeRange {
            start: now - Duration::hours(1),
            end: now,
        };
        for interval in [
            Interval::Total,
            Interval::Minute,
            Interval::FiveMinutes,
            Interval::FifteenMinutes,
            Interval::ThirtyMinutes,
            Interval::Hour,
            Interval::Day,
        ] {
            assert!(!interval.name().is_empty());
            assert!(!interval.words().is_empty());
            assert_eq!(interval == Interval::Total, interval.minutes() == 0);
            assert_eq!(
                interval == Interval::Total,
                interval.ch_bucket_expr().is_none()
            );
            assert_eq!(
                interval == Interval::Day,
                interval.calendar_note().is_some()
            );
            assert!(interval.buckets_in(win) >= 1);
        }

        for agg in [
            "Avg", "Min", "Max", "Sum", "Count", "P50", "P75", "P90", "P95", "P99",
        ] {
            assert!(aggregation_sql(agg).is_some());
        }
        assert!(aggregation_sql("Unknown").is_none());

        assert!(parse_azure_resource_id("/other/123").is_none());
        assert!(parse_azure_resource_id("/subscriptions/s1/resourceGroups/rg").is_none());
        assert!(parse_azure_resource_id(
            "/subscriptions/s1/resourceGroups/rg/providers/Microsoft.Web/sites"
        )
        .is_none());

        let mut azure_attrs = BTreeMap::new();
        azure_attrs.insert(
            AZURE_RESOURCE_ID_ATTRIBUTE.to_string(),
            "/subscriptions/s1/resourceGroups/shop/providers/Microsoft.ServiceBus/namespaces/orders"
                .to_string(),
        );
        // Counts metric (sums at Hour too)
        assert!(choose_cloud_resource_aggregation(
            Some("Sum"),
            "azure_incomingmessages_total",
            &azure_attrs,
            Interval::Hour
        )
        .explanation
        .is_empty());
        assert!(choose_cloud_resource_aggregation(
            Some("Avg"),
            "azure_incomingmessages_total",
            &azure_attrs,
            Interval::Hour
        )
        .explanation
        .contains("Avg is the average"));
        assert!(choose_cloud_resource_aggregation(
            Some("Max"),
            "azure_incomingmessages_total",
            &azure_attrs,
            Interval::Hour
        )
        .explanation
        .contains("Max is taken over"));
        // Amounts metric (sums only at Minute, not Hour)
        assert!(choose_cloud_resource_aggregation(
            Some("Sum"),
            "azure_activemessages_average",
            &azure_attrs,
            Interval::Hour
        )
        .explanation
        .contains("A Sum in Hour intervals"));
        assert!(choose_cloud_resource_aggregation(
            Some("Avg"),
            "azure_activemessages_average",
            &azure_attrs,
            Interval::Hour
        )
        .explanation
        .contains("adds up across them only a minute at a time"));
        assert_eq!(
            choose_cloud_resource_aggregation(
                None,
                "azure_activemessages_average",
                &azure_attrs,
                Interval::Minute
            )
            .aggregation,
            "Sum"
        );

        // parse_attribute_filter & parse_group_by edges
        let mut blank_attr = Map::new();
        blank_attr.insert("attributes".to_string(), json!({ "  ": "ignored" }));
        assert_eq!(parse_attribute_filter(&blank_attr), Ok(None));

        let mut empty_gb = Map::new();
        empty_gb.insert("groupBy".to_string(), json!(""));
        assert_eq!(parse_group_by(&empty_gb), Ok(Vec::new()));

        let mut single_gb = Map::new();
        single_gb.insert("groupBy".to_string(), json!("state"));
        assert_eq!(parse_group_by(&single_gb), Ok(vec!["state".to_string()]));

        let mut dedup_gb = Map::new();
        dedup_gb.insert("groupBy".to_string(), json!(["", "state", "state"]));
        assert_eq!(parse_group_by(&dedup_gb), Ok(vec!["state".to_string()]));

        let mut bad_type_gb = Map::new();
        bad_type_gb.insert("groupBy".to_string(), json!([123]));
        assert!(parse_group_by(&bad_type_gb).is_err());

        let mut long_gb = Map::new();
        long_gb.insert("groupBy".to_string(), json!(["k".repeat(260)]));
        assert!(parse_group_by(&long_gb).is_err());

        // Numeric formatting helpers
        assert_eq!(json_f64(Some(&json!("12.5"))), Some(12.5));
        assert_eq!(json_f64(Some(&json!(false))), None);
        assert_eq!(json_u64(Some(&json!(42.0))), 42);
        assert_eq!(json_u64(Some(&json!("17"))), 17);
        assert_eq!(json_u64(Some(&json!(null))), 0);
        assert_eq!(short_number(None), "no data");
        assert_eq!(short_number(Some(f64::NAN)), "no data");
        assert_eq!(short_number(Some(12.345)), "12.35");
    }
}

#[cfg(test)]
#[path = "resource_telemetry_tests.rs"]
mod coverage_tests;
