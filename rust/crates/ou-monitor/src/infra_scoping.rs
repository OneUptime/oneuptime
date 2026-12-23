//! Infrastructure & telemetry monitor resource scoping, lookback/bucket resolution,
//! distribution-aware ClickHouse metric SQL, absence-series injection, anomaly
//! baseline queries, and security watchlist SQL compilation (`#14431`).

use crate::criteria::stored_id;
use crate::criteria_types::monitor_type;
use crate::grouping::compute_series_fingerprint;
use crate::metric_eval::{
    build_baseline_from_samples, convert_metric_unit, iso_hour_of_week, to_stored_hour_of_week,
    LearnedBaseline,
};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Utc};
use ou_db_ch::ClickHouseClient;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr};
use uuid::Uuid;

/// Default lookback windows in seconds per telemetry monitor type.
pub const DEFAULT_LOGS_LOOKBACK_SECONDS: i64 = 60;
pub const DEFAULT_TRACES_LOOKBACK_SECONDS: i64 = 60;
pub const DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS: i64 = 60;
pub const DEFAULT_PROFILES_LOOKBACK_SECONDS: i64 = 300;
pub const DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS: i64 = 60;
pub const DEFAULT_LLM_LOOKBACK_SECONDS: i64 = 900;
pub const DEFAULT_METRICS_LOOKBACK_SECONDS: i64 = 300;
pub const MAX_LLM_LOOKBACK_SECONDS: i64 = 7 * 86_400;

/// Maximum rows fetched per aggregated metric query, the newest ones.
pub const MAX_METRIC_QUERY_ROWS: usize = 100_000;
/// Whether a metric row holds a value: a marker that its series went stale holds none.
pub(crate) const METRIC_ROW_HAS_VALUE_SQL: &str = "(isNotNull(value) OR isNotNull(count) OR notEmpty(bucketCounts) OR notEmpty(positiveBucketCounts) OR notEmpty(summaryValues))";
/// Maximum finished pod UIDs excluded for Kubernetes request metrics.
const MAX_FINISHED_POD_UIDS: usize = 5_000;
/// Maximum absent hosts / fleet entities / IoT devices injected per check.
const MAX_ABSENT_SERIES: usize = 500;
/// Maximum baseline lookback window in days.
pub(crate) const MAX_ANOMALY_WINDOW_DAYS: i64 = 90;

/// Effective ClickHouse WHERE clauses and metadata resolved for a metric-backed monitor step.
#[derive(Debug, Clone, Default)]
pub struct ResolvedInfraScope {
    /// Additional ClickHouse SQL predicates (`attributes[...] = ...`, `primaryEntityId IN (...)`, etc.).
    pub sql_clauses: Vec<String>,
    /// Key-value attributes applied to every query (used to determine if anomaly baseline is narrowed).
    pub applied_attributes: BTreeMap<String, String>,
    /// Resolved primary resource identifier (from PG `resourceId` or step JSON).
    pub primary_identifier: Option<String>,
    /// Optional OpenStack neutron label aliasing (`id`->`network_id`, `name`->`network_name`).
    pub is_openstack: bool,
    /// Optional Storage Array system type (`pure-flasharray`, `powermax`, etc.).
    pub storage_system: Option<String>,
    /// Fleet-level group-by key if monitor is unscoped (for absence series injection).
    pub absence_kind: Option<AbsenceKind>,
}

/// Which absence series generator applies to this monitor when unscoped or fleet-scoped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbsenceKind {
    Host,
    KubernetesCluster,
    DockerHost,
    PodmanHost,
    DockerSwarmCluster,
    ProxmoxCluster,
    OpenStackCloud,
    VmwareVCenter,
    XcpNgPool,
    CephCluster,
    StorageArray,
    IoTDevice { fleet_identifier: String },
}

/// ClickHouse quote helper (`ou_db_ch::quote_clickhouse_string`).
pub fn ch_quote(raw: &str) -> String {
    ou_db_ch::quote_clickhouse_string(raw)
}

/// ClickHouse IN list helper (`ou_db_ch::quote_clickhouse_in_list`).
pub fn ch_in_list(values: &[String]) -> String {
    ou_db_ch::quote_clickhouse_in_list(values)
}

/// ClickHouse `DateTime64(9, 'UTC')` literal matching OneUptime's nanosecond
/// telemetry schemas (`MetricItemV3`, `LogItemV2`, `SpanItemV2`, `ExceptionInstance`,
/// `ProfileItemV2`).
pub fn ch_ts(dt: DateTime<Utc>) -> String {
    format!(
        "toDateTime64('{}', 9, 'UTC')",
        ou_db_ch::format_clickhouse_datetime64(dt)
    )
}

pub fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn string_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|item| {
                stored_id(Some(item)).or_else(|| {
                    item.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
            })
            .collect(),
        Some(other) => stored_id(Some(other)).into_iter().collect(),
        None => Vec::new(),
    }
}

/// Resolves the step's JSON config object for any metric-backed monitor type,
/// supporting both canonical Node keys (`xcpNgMonitor`, `iotMonitor`) and legacy aliases.
pub fn metric_config_for_step<'a>(
    step: &'a Map<String, Value>,
    mtype: &str,
) -> Option<&'a Map<String, Value>> {
    match mtype {
        monitor_type::KUBERNETES => step
            .get("kubernetesMonitor")
            .or_else(|| step.get("metricMonitor"))
            .and_then(Value::as_object),
        monitor_type::DOCKER => step
            .get("dockerMonitor")
            .or_else(|| step.get("metricMonitor"))
            .and_then(Value::as_object),
        monitor_type::HOST => step
            .get("hostMonitor")
            .or_else(|| step.get("metricMonitor"))
            .and_then(Value::as_object),
        monitor_type::PODMAN => step
            .get("podmanMonitor")
            .or_else(|| step.get("metricMonitor"))
            .and_then(Value::as_object),
        monitor_type::DOCKER_SWARM => step
            .get("dockerSwarmMonitor")
            .or_else(|| step.get("metricMonitor"))
            .and_then(Value::as_object),
        monitor_type::PROXMOX => step
            .get("proxmoxMonitor")
            .or_else(|| step.get("metricMonitor"))
            .and_then(Value::as_object),
        monitor_type::OPENSTACK => step
            .get("openstackMonitor")
            .or_else(|| step.get("openStackMonitor"))
            .or_else(|| step.get("metricMonitor"))
            .and_then(Value::as_object),
        monitor_type::VMWARE => step
            .get("vmwareMonitor")
            .or_else(|| step.get("metricMonitor"))
            .and_then(Value::as_object),
        monitor_type::XCP_NG => step
            .get("xcpNgMonitor")
            .or_else(|| step.get("xcpngMonitor"))
            .or_else(|| step.get("metricMonitor"))
            .and_then(Value::as_object),
        monitor_type::CEPH => step
            .get("cephMonitor")
            .or_else(|| step.get("metricMonitor"))
            .and_then(Value::as_object),
        monitor_type::STORAGE_ARRAY => step
            .get("storageArrayMonitor")
            .or_else(|| step.get("metricMonitor"))
            .and_then(Value::as_object),
        monitor_type::IOT_DEVICE => step
            .get("iotMonitor")
            .or_else(|| step.get("iotDeviceMonitor"))
            .or_else(|| step.get("metricMonitor"))
            .and_then(Value::as_object),
        _ => step.get("metricMonitor").and_then(Value::as_object),
    }
}

/// Parses all 20 `RollingTime` enum strings, human duration strings (`"15m"`, `"2 hours"`,
/// `"7d"`, `"30s"`), and ISO-8601 durations (`"PT15M"`, `"PT2H"`, `"P7D"`).
pub fn parse_rolling_time_seconds(raw: &str) -> Option<i64> {
    let norm = raw.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return None;
    }
    match norm.as_str() {
        "past 1 minute" => return Some(60),
        "past 5 minutes" => return Some(5 * 60),
        "past 10 minutes" => return Some(10 * 60),
        "past 15 minutes" => return Some(15 * 60),
        "past 30 minutes" => return Some(30 * 60),
        "past 1 hour" => return Some(3_600),
        "past 2 hours" => return Some(2 * 3_600),
        "past 3 hours" => return Some(3 * 3_600),
        "past 6 hours" => return Some(6 * 3_600),
        "past 12 hours" => return Some(12 * 3_600),
        "past 1 day" => return Some(86_400),
        "past 2 days" => return Some(2 * 86_400),
        "past 3 days" => return Some(3 * 86_400),
        "past 7 days" => return Some(7 * 86_400),
        "past 14 days" => return Some(14 * 86_400),
        "past 30 days" => return Some(30 * 86_400),
        "past 60 days" => return Some(60 * 86_400),
        "past 90 days" => return Some(90 * 86_400),
        "past 180 days" => return Some(180 * 86_400),
        "past 365 days" => return Some(365 * 86_400),
        _ => {}
    }

    // ISO-8601 duration: P<n>D, PT<n>H, PT<n>M, PT<n>S, P<n>W
    if let Some(rest) = norm.strip_prefix('p') {
        let mut total: i64 = 0;
        let mut in_time = false;
        let mut num_buf = String::new();
        let mut any = false;
        for ch in rest.chars() {
            if ch == 't' {
                in_time = true;
                continue;
            }
            if ch.is_ascii_digit() {
                num_buf.push(ch);
                continue;
            }
            let val: i64 = num_buf.parse().ok()?;
            num_buf.clear();
            let mult = match (in_time, ch) {
                (false, 'w') => 7 * 86_400,
                (false, 'd') => 86_400,
                (true, 'h') => 3_600,
                (true, 'm') => 60,
                (true, 's') => 1,
                _ => return None,
            };
            total = total.saturating_add(val.saturating_mul(mult));
            any = true;
        }
        if any && total > 0 {
            return Some(total);
        }
    }

    // Human duration: "15 minutes", "2h", "7d", "30s", "10 min"
    let stripped = norm.strip_prefix("past ").unwrap_or(&norm).trim();
    let digit_end = stripped
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(stripped.len());
    if digit_end > 0 && digit_end < stripped.len() {
        let n: i64 = stripped[..digit_end].parse().ok()?;
        let unit = stripped[digit_end..].trim();
        let mult = match unit {
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600,
            "d" | "day" | "days" => 86_400,
            "w" | "wk" | "wks" | "week" | "weeks" => 7 * 86_400,
            _ => return None,
        };
        let total = n.saturating_mul(mult);
        if total > 0 {
            return Some(total);
        }
    }
    None
}

/// The longest window a monitor looks back over, in minutes: ten years. Windows are typed, and one
/// of any number of digits stays a date.
pub const MAX_MONITOR_WINDOW_MINUTES: i64 = 10 * 366 * 24 * 60;

/// Extracts lookback window in seconds with per-type default, reading `primary_field`,
/// optional `fallback_field`, `lastXSeconds`, and `rollingTime`; at most
/// [`MAX_MONITOR_WINDOW_MINUTES`].
pub fn extract_lookback_seconds_with_default(
    cfg: Option<&Map<String, Value>>,
    primary_field: &str,
    fallback_field: Option<&str>,
    default_secs: i64,
) -> i64 {
    configured_lookback_seconds(cfg, primary_field, fallback_field, default_secs)
        .min(MAX_MONITOR_WINDOW_MINUTES * 60)
}

fn configured_lookback_seconds(
    cfg: Option<&Map<String, Value>>,
    primary_field: &str,
    fallback_field: Option<&str>,
    default_secs: i64,
) -> i64 {
    let Some(cfg) = cfg else {
        return default_secs;
    };
    let numeric = cfg
        .get(primary_field)
        .or_else(|| fallback_field.and_then(|f| cfg.get(f)))
        .or_else(|| cfg.get("lastXSeconds"))
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_f64().map(|f| f.round() as i64))
                .or_else(|| v.as_str()?.trim().parse::<i64>().ok())
        })
        .filter(|&s| s > 0);
    if let Some(secs) = numeric {
        return secs;
    }
    if let Some(rolling) = cfg.get("rollingTime").and_then(Value::as_str) {
        if let Some(secs) = parse_rolling_time_seconds(rolling) {
            return secs;
        }
    }
    default_secs
}

/// Returns the default rolling window (in seconds) for a metric-backed monitor type
/// when neither `lastXSecondsOfMetrics` nor `rollingTime` is configured.
pub fn default_metric_lookback_seconds(mtype: &str) -> i64 {
    match mtype {
        monitor_type::OPENSTACK => 15 * 60,
        monitor_type::VMWARE | monitor_type::STORAGE_ARRAY => 5 * 60,
        monitor_type::HOST | monitor_type::METRICS => 60,
        _ => DEFAULT_METRICS_LOOKBACK_SECONDS,
    }
}

/// Computes ClickHouse aggregation bucket width in seconds (`AggregationIntervalUtil`).
pub fn aggregation_bucket_seconds(lookback_secs: i64) -> i64 {
    if lookback_secs <= 3 * 3_600 {
        60
    } else if lookback_secs <= 24 * 3_600 {
        300
    } else if lookback_secs <= 7 * 86_400 {
        3_600
    } else {
        86_400
    }
}

/// Extracts group-by attribute keys from `metricQueryData`, checking `groupByAttributeKeys`
/// first (what Dashboard & all built-in templates save), then unioning `groupBy` / `groupByAttribute`.
pub fn extract_group_by_keys(obj: Option<&Map<String, Value>>) -> Vec<String> {
    let Some(obj) = obj else {
        return Vec::new();
    };
    let mut keys: Vec<String> = Vec::new();
    let mut push_unique = |raw: &str| {
        let trimmed = raw.trim();
        let clean = trimmed.strip_prefix("attributes.").unwrap_or(trimmed);
        if !clean.is_empty()
            && clean != "time"
            && clean != "name"
            && !keys.iter().any(|k| k == clean)
        {
            keys.push(clean.to_string());
        }
    };

    if let Some(Value::Array(arr)) = obj.get("groupByAttributeKeys") {
        for item in arr {
            if let Some(s) = item.as_str() {
                push_unique(s);
            }
        }
    }
    if let Some(gb) = obj.get("groupBy") {
        match gb {
            Value::Object(map) => {
                for (k, v) in map {
                    if v == &Value::Bool(true) {
                        push_unique(k);
                    }
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        push_unique(s);
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(attr) = non_empty_str(obj.get("groupByAttribute")) {
        push_unique(attr);
    }
    keys
}

/// Resolves live resource identifier from PG `"resourceId"` when set on a monitor step
/// (`InfrastructureResourceBinding`), falling back to the step's stored identifier string.
async fn resolve_bound_resource_identifier(
    pool: &PgPool,
    project_id: Uuid,
    mtype: &str,
    cfg: &Map<String, Value>,
    fallback_field: &str,
) -> (Option<String>, Option<String>) {
    let stored_fallback = non_empty_str(cfg.get(fallback_field)).map(ToString::to_string);
    let stored_storage_sys = non_empty_str(cfg.get("storageSystem")).map(ToString::to_string);
    let Some(resource_id) = stored_id(cfg.get("resourceId")).and_then(|s| Uuid::parse_str(&s).ok())
    else {
        return (stored_fallback, stored_storage_sys);
    };

    let (table, col, extra_col) = match mtype {
        monitor_type::HOST => ("Host", "hostIdentifier", None),
        monitor_type::KUBERNETES => ("KubernetesCluster", "clusterIdentifier", None),
        monitor_type::DOCKER => ("DockerHost", "hostIdentifier", None),
        monitor_type::PODMAN => ("PodmanHost", "hostIdentifier", None),
        monitor_type::DOCKER_SWARM => ("DockerSwarmCluster", "name", None),
        monitor_type::PROXMOX => ("ProxmoxCluster", "name", None),
        monitor_type::OPENSTACK => ("OpenStackCloud", "name", None),
        monitor_type::VMWARE => ("VMwareVCenter", "name", None),
        monitor_type::XCP_NG => ("XcpNgPool", "poolIdentifier", None),
        monitor_type::CEPH => ("CephCluster", "name", None),
        monitor_type::STORAGE_ARRAY => ("StorageArray", "name", Some("storageSystem")),
        monitor_type::IOT_DEVICE => ("IoTFleet", "name", None),
        _ => return (stored_fallback, stored_storage_sys),
    };

    let sql = if let Some(extra) = extra_col {
        format!(
            r#"SELECT "{col}", "{extra}" FROM "{table}" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL LIMIT 1"#
        )
    } else {
        format!(
            r#"SELECT "{col}" FROM "{table}" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL LIMIT 1"#
        )
    };

    match sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(resource_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
    {
        Ok(Some(row)) => {
            let id_val: Option<String> = row
                .try_get::<Option<String>, _>(col)
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let extra_val = extra_col
                .and_then(|e| row.try_get::<Option<String>, _>(e).ok().flatten())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            (id_val.or(stored_fallback), extra_val.or(stored_storage_sys))
        }
        _ => (stored_fallback, stored_storage_sys),
    }
}

fn add_scope_eq(scope: &mut ResolvedInfraScope, key: &str, val: &str) {
    scope
        .sql_clauses
        .push(format!("attributes[{}] = {}", ch_quote(key), ch_quote(val)));
    scope
        .applied_attributes
        .insert(key.to_string(), val.to_string());
}

/// Resolves complete per-type ClickHouse resource scope predicates for any of the 13
/// metric-backed monitor types (`#14431` Finding 1).
pub async fn resolve_infra_scope(
    pool: &PgPool,
    project_id: Uuid,
    mtype: &str,
    cfg: Option<&Map<String, Value>>,
    metric_name: Option<&str>,
) -> ResolvedInfraScope {
    let mut scope = ResolvedInfraScope::default();
    let Some(cfg) = cfg else {
        return scope;
    };

    match mtype {
        monitor_type::METRICS => {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                scope
                    .sql_clauses
                    .push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
        }
        monitor_type::HOST
        | monitor_type::DOCKER
        | monitor_type::PODMAN
        | monitor_type::KUBERNETES
        | monitor_type::DOCKER_SWARM => {
            resolve_host_and_container_scope(pool, project_id, mtype, cfg, &mut scope).await;
        }
        monitor_type::PROXMOX
        | monitor_type::OPENSTACK
        | monitor_type::VMWARE
        | monitor_type::XCP_NG
        | monitor_type::CEPH
        | monitor_type::STORAGE_ARRAY
        | monitor_type::IOT_DEVICE => {
            resolve_virtualization_storage_and_iot_scope(
                pool,
                project_id,
                mtype,
                cfg,
                metric_name,
                &mut scope,
            )
            .await;
        }
        _ => {}
    }

    scope
}

async fn resolve_host_and_container_scope(
    pool: &PgPool,
    project_id: Uuid,
    mtype: &str,
    cfg: &Map<String, Value>,
    scope: &mut ResolvedInfraScope,
) {
    match mtype {
        monitor_type::HOST => {
            let (host_id, _) =
                resolve_bound_resource_identifier(pool, project_id, mtype, cfg, "hostIdentifier")
                    .await;
            if let Some(id) = host_id
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
            {
                scope.primary_identifier = Some(id.clone());
                add_scope_eq(scope, "resource.host.name", &id);
            } else {
                scope.absence_kind = Some(AbsenceKind::Host);
            }
        }
        monitor_type::DOCKER | monitor_type::PODMAN => {
            let runtime = if mtype == monitor_type::DOCKER {
                "docker"
            } else {
                "podman"
            };
            add_scope_eq(scope, "resource.container.runtime", runtime);
            let (host_id, _) =
                resolve_bound_resource_identifier(pool, project_id, mtype, cfg, "hostIdentifier")
                    .await;
            if let Some(id) = host_id
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
            {
                scope.primary_identifier = Some(id.clone());
                add_scope_eq(scope, "resource.host.name", &id);
            } else {
                scope.absence_kind = Some(if mtype == monitor_type::DOCKER {
                    AbsenceKind::DockerHost
                } else {
                    AbsenceKind::PodmanHost
                });
            }
            if let Some(cf) = cfg
                .get("containerFilters")
                .or_else(|| cfg.get("resourceFilters"))
                .and_then(Value::as_object)
            {
                if let Some(name) = non_empty_str(cf.get("containerName")) {
                    add_scope_eq(scope, "resource.container.name", name);
                }
                if let Some(img) = non_empty_str(cf.get("containerImage")) {
                    add_scope_eq(scope, "resource.container.image.name", img);
                }
            }
        }
        monitor_type::KUBERNETES => {
            let (cluster_id, _) = resolve_bound_resource_identifier(
                pool,
                project_id,
                mtype,
                cfg,
                "clusterIdentifier",
            )
            .await;
            if let Some(id) = cluster_id {
                scope.primary_identifier = Some(id.clone());
                add_scope_eq(scope, "resource.k8s.cluster.name", &id);
            } else {
                scope.absence_kind = Some(AbsenceKind::KubernetesCluster);
            }
            if let Some(rf) = cfg.get("resourceFilters").and_then(Value::as_object) {
                if let Some(ns) = non_empty_str(rf.get("namespace")) {
                    add_scope_eq(scope, "resource.k8s.namespace.name", ns);
                }
                if let Some(node) = non_empty_str(rf.get("nodeName")) {
                    add_scope_eq(scope, "resource.k8s.node.name", node);
                }
                if let Some(pod) = non_empty_str(rf.get("podName")) {
                    add_scope_eq(scope, "resource.k8s.pod.name", pod);
                }
                if let Some(wl) = non_empty_str(rf.get("workloadName")) {
                    let kind_raw = non_empty_str(rf.get("workloadType")).unwrap_or("deployment");
                    let kind: String = kind_raw
                        .chars()
                        .filter(char::is_ascii_alphabetic)
                        .map(|c| c.to_ascii_lowercase())
                        .collect();
                    let effective_kind = if kind.is_empty() {
                        "deployment".to_string()
                    } else {
                        kind
                    };
                    let attr = format!("resource.k8s.{effective_kind}.name");
                    add_scope_eq(scope, &attr, wl);
                }
            }
        }
        monitor_type::DOCKER_SWARM => {
            let (cluster_id, _) = resolve_bound_resource_identifier(
                pool,
                project_id,
                mtype,
                cfg,
                "clusterIdentifier",
            )
            .await;
            if let Some(id) = cluster_id {
                scope.primary_identifier = Some(id.clone());
                add_scope_eq(scope, "resource.docker.swarm.cluster.name", &id);
            } else {
                scope.absence_kind = Some(AbsenceKind::DockerSwarmCluster);
            }
            if let Some(rf) = cfg.get("resourceFilters").and_then(Value::as_object) {
                if let Some(c) = non_empty_str(rf.get("containerName")) {
                    add_scope_eq(scope, "resource.container.name", c);
                }
                if let Some(n) = non_empty_str(rf.get("nodeName")) {
                    add_scope_eq(scope, "resource.docker.swarm.node.name", n);
                }
                let svc = non_empty_str(rf.get("serviceName"));
                if let Some(s) = svc {
                    add_scope_eq(scope, "resource.docker.swarm.service.name", s);
                } else if rf.get("tasksOnly") == Some(&Value::Bool(true)) {
                    scope.sql_clauses.push(
                        "mapContains(attributes, 'resource.docker.swarm.service.name')".to_string(),
                    );
                }
                if let Some(img) = non_empty_str(rf.get("containerImage")) {
                    let clause = docker_swarm_image_clause(img);
                    scope.sql_clauses.push(clause);
                    scope
                        .applied_attributes
                        .insert("resource.container.image.name".to_string(), img.to_string());
                }
            }
        }
        _ => {}
    }
}

async fn resolve_virtualization_storage_and_iot_scope(
    pool: &PgPool,
    project_id: Uuid,
    mtype: &str,
    cfg: &Map<String, Value>,
    metric_name: Option<&str>,
    scope: &mut ResolvedInfraScope,
) {
    match mtype {
        monitor_type::PROXMOX => {
            let (cluster_id, _) = resolve_bound_resource_identifier(
                pool,
                project_id,
                mtype,
                cfg,
                "clusterIdentifier",
            )
            .await;
            if let Some(id) = cluster_id {
                scope.primary_identifier = Some(id.clone());
                add_scope_eq(scope, "resource.proxmox.cluster.name", &id);
            } else {
                scope.absence_kind = Some(AbsenceKind::ProxmoxCluster);
            }
            if let Some(rf) = cfg.get("resourceFilters").and_then(Value::as_object) {
                // Precedence: guestId > nodeName > scope/pveId
                if let Some(guest) = non_empty_str(rf.get("guestId")) {
                    add_scope_eq(scope, "id", guest);
                } else if let Some(node) = non_empty_str(rf.get("nodeName")) {
                    add_scope_eq(scope, "pve.scope", "node");
                    add_scope_eq(scope, "pve.id", node);
                } else {
                    if let Some(s) = non_empty_str(rf.get("scope")) {
                        add_scope_eq(scope, "pve.scope", s);
                    }
                    if let Some(pid) = non_empty_str(rf.get("pveId")) {
                        add_scope_eq(scope, "pve.id", pid);
                    }
                }
            }
        }
        monitor_type::OPENSTACK => {
            scope.is_openstack = true;
            let (cloud_id, _) =
                resolve_bound_resource_identifier(pool, project_id, mtype, cfg, "cloudIdentifier")
                    .await;
            if let Some(id) = cloud_id {
                scope.primary_identifier = Some(id.clone());
                add_scope_eq(scope, "resource.openstack.cloud.name", &id);
            } else {
                scope.absence_kind = Some(AbsenceKind::OpenStackCloud);
            }
            if let Some(rf) = cfg.get("resourceFilters").and_then(Value::as_object) {
                if let Some(region) = non_empty_str(rf.get("regionName")) {
                    add_scope_eq(scope, "openstack.region.name", region);
                }
                if let Some(az) = non_empty_str(rf.get("availabilityZone")) {
                    let attr = openstack_az_label(metric_name);
                    add_scope_eq(scope, attr, az);
                }
                if let Some(hv) = non_empty_str(rf.get("hypervisorName")) {
                    let attr = openstack_hypervisor_label(metric_name);
                    add_scope_eq(scope, attr, hv);
                }
                if let Some(svc) = non_empty_str(rf.get("serviceName")) {
                    add_scope_eq(scope, "service", svc);
                }
                if let Some(proj) = non_empty_str(rf.get("projectId")) {
                    let attr = openstack_project_label(metric_name);
                    add_scope_eq(scope, attr, proj);
                }
            }
        }
        monitor_type::VMWARE => {
            let (vc_id, _) = resolve_bound_resource_identifier(
                pool,
                project_id,
                mtype,
                cfg,
                "vcenterIdentifier",
            )
            .await;
            if let Some(id) = vc_id {
                scope.primary_identifier = Some(id.clone());
                add_scope_eq(scope, "resource.vmware.vcenter.name", &id);
            } else {
                scope.absence_kind = Some(AbsenceKind::VmwareVCenter);
            }
            if let Some(rf) = cfg.get("resourceFilters").and_then(Value::as_object) {
                for (field, attr) in [
                    ("datacenterName", "resource.vcenter.datacenter.name"),
                    ("clusterName", "resource.vcenter.cluster.name"),
                    ("hostName", "resource.vcenter.host.name"),
                    ("vmName", "resource.vcenter.vm.name"),
                    ("datastoreName", "resource.vcenter.datastore.name"),
                    (
                        "resourcePoolPath",
                        "resource.vcenter.resource_pool.inventory_path",
                    ),
                ] {
                    if let Some(val) = non_empty_str(rf.get(field)) {
                        add_scope_eq(scope, attr, val);
                    }
                }
            }
        }
        monitor_type::XCP_NG => {
            let (pool_id, _) =
                resolve_bound_resource_identifier(pool, project_id, mtype, cfg, "poolIdentifier")
                    .await;
            if let Some(id) = pool_id
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
            {
                scope.primary_identifier = Some(id.clone());
                add_scope_eq(scope, "resource.xcp_ng.pool.id", &id);
            } else {
                scope.absence_kind = Some(AbsenceKind::XcpNgPool);
            }
            if let Some(rf) = cfg.get("resourceFilters").and_then(Value::as_object) {
                if let Some(s) = non_empty_str(rf.get("scope")) {
                    add_scope_eq(scope, "xcp_ng.scope", &s.to_ascii_lowercase());
                }
                if let Some(xid) = non_empty_str(rf.get("xcpNgId")) {
                    add_scope_eq(scope, "xcp_ng.id", &xid.to_ascii_lowercase());
                }
                if let Some(host) = non_empty_str(rf.get("hostName")) {
                    add_scope_eq(scope, "host_name", host);
                }
            }
        }
        monitor_type::CEPH => {
            let (cluster_id, _) = resolve_bound_resource_identifier(
                pool,
                project_id,
                mtype,
                cfg,
                "clusterIdentifier",
            )
            .await;
            if let Some(id) = cluster_id {
                scope.primary_identifier = Some(id.clone());
                add_scope_eq(scope, "resource.ceph.cluster.name", &id);
            } else {
                scope.absence_kind = Some(AbsenceKind::CephCluster);
            }
            if let Some(rf) = cfg.get("resourceFilters").and_then(Value::as_object) {
                if let Some(osd) = non_empty_str(rf.get("osdId")) {
                    add_scope_eq(scope, "ceph_daemon", osd);
                }
                if let Some(pid) = non_empty_str(rf.get("poolId")) {
                    add_scope_eq(scope, "pool_id", pid);
                }
            }
        }
        monitor_type::STORAGE_ARRAY => {
            let (arr_id, storage_sys) =
                resolve_bound_resource_identifier(pool, project_id, mtype, cfg, "arrayIdentifier")
                    .await;
            scope.storage_system = storage_sys.clone();
            if let Some(id) = arr_id {
                scope.primary_identifier = Some(id.clone());
                add_scope_eq(scope, "resource.storage.array.name", &id);
            } else {
                scope.absence_kind = Some(AbsenceKind::StorageArray);
            }
            if let Some(rf) = cfg.get("resourceFilters").and_then(Value::as_object) {
                let sys = storage_sys.as_deref().unwrap_or("");
                for (field, obj_kind) in [
                    ("volumeName", "Volume"),
                    ("hostName", "Host"),
                    ("podName", "Pod"),
                    ("componentName", "Hardware"),
                    ("fileSystemName", "FileSystem"),
                    ("bucketName", "Bucket"),
                ] {
                    if let Some(val) = non_empty_str(rf.get(field)) {
                        let attr = storage_array_object_label(obj_kind, sys, metric_name);
                        add_scope_eq(scope, attr, val);
                    }
                }
            }
        }
        monitor_type::IOT_DEVICE => {
            let (fleet_id, _) =
                resolve_bound_resource_identifier(pool, project_id, mtype, cfg, "fleetIdentifier")
                    .await;
            let rf = cfg.get("resourceFilters").and_then(Value::as_object);
            let dev_id = rf.and_then(|r| non_empty_str(r.get("deviceId")));
            let dev_type = rf.and_then(|r| non_empty_str(r.get("deviceType")));

            if let Some(fleet) = fleet_id {
                scope.primary_identifier = Some(fleet.clone());
                scope.sql_clauses.push(format!(
                    "lower(attributes['resource.iot.fleet.name']) = lower({})",
                    ch_quote(&fleet)
                ));
                scope
                    .applied_attributes
                    .insert("resource.iot.fleet.name".to_string(), fleet.clone());
                if dev_id.is_none() && dev_type.is_none() {
                    scope.absence_kind = Some(AbsenceKind::IoTDevice {
                        fleet_identifier: fleet,
                    });
                }
            }
            if let Some(id) = dev_id {
                add_scope_eq(scope, "device.id", id);
            }
            if let Some(dt) = dev_type {
                add_scope_eq(scope, "iot.device.type", dt);
            }
        }
        _ => {}
    }
}

fn docker_swarm_image_clause(raw_image: &str) -> String {
    let base = raw_image.split('@').next().unwrap_or(raw_image).trim();
    let has_tag = base
        .rsplit('/')
        .next()
        .is_some_and(|last| last.contains(':'));
    let mut parts = vec![
        format!(
            "attributes['resource.container.image.name'] = {}",
            ch_quote(base)
        ),
        format!(
            "startsWith(attributes['resource.container.image.name'], {})",
            ch_quote(&format!("{base}@"))
        ),
    ];
    if !has_tag {
        let latest = format!("{base}:latest");
        parts.push(format!(
            "attributes['resource.container.image.name'] = {}",
            ch_quote(&latest)
        ));
        parts.push(format!(
            "startsWith(attributes['resource.container.image.name'], {})",
            ch_quote(&format!("{latest}@"))
        ));
    }
    format!("({})", parts.join(" OR "))
}

fn openstack_az_label(metric_name: Option<&str>) -> &'static str {
    let name = metric_name.unwrap_or("").to_ascii_lowercase();
    if name.contains("agent") || name.contains("service") || name.contains("nova_services") {
        "zone"
    } else {
        "availability_zone"
    }
}

fn openstack_hypervisor_label(metric_name: Option<&str>) -> &'static str {
    let name = metric_name.unwrap_or("").to_ascii_lowercase();
    if name.contains("hypervisor") || name.contains("placement") {
        "hostname"
    } else {
        "hypervisor_hostname"
    }
}

fn openstack_project_label(metric_name: Option<&str>) -> &'static str {
    let name = metric_name.unwrap_or("").to_ascii_lowercase();
    if name.contains("cinder") || name.contains("swift") || name.contains("identity") {
        "project_id"
    } else {
        "tenant_id"
    }
}

fn storage_array_object_label(
    obj_kind: &str,
    storage_system: &str,
    metric_name: Option<&str>,
) -> &'static str {
    let sys = storage_system.trim().to_ascii_lowercase();
    let mname = metric_name.unwrap_or("").to_ascii_lowercase();
    match (sys.as_str(), obj_kind) {
        ("powermax" | "dell-powermax", "Volume") => "volume",
        ("powermax" | "dell-powermax", "Hardware") => "component",
        ("powerscale" | "isilon" | "dell-powerscale", "Hardware") => "node",
        ("powerscale" | "isilon" | "dell-powerscale", "FileSystem") => "quota",
        ("ontap" | "netapp-ontap" | "netapp", "Volume") => "volume",
        ("ontap" | "netapp-ontap" | "netapp", "Hardware") => "node",
        ("flashblade" | "pure-flashblade", _) => "name",
        (_, "Host") => "host",
        (_, "Hardware") => "component_name",
        (_, "Pod") if mname.contains("replica") => "local_pod",
        _ => "name",
    }
}

/// Queries ClickHouse for Succeeded (3) or Failed (4) Kubernetes pod UIDs in `[start, end]`
/// so `k8s.container.cpu_request` and `k8s.container.memory_request` exclude finished pods
/// (`KubernetesFinishedPods.ts`). Fails open to empty vec on query error.
pub async fn fetch_kubernetes_finished_pod_uids(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    cluster_identifier: Option<&str>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Vec<String> {
    let mut clauses = vec![
        format!("projectId = {}", ch_quote(&project_id.to_string())),
        "name = 'k8s.pod.phase'".to_string(),
        format!("time >= {}", ch_ts(start)),
        format!("time <= {}", ch_ts(end)),
        "value >= 3 AND value <= 4".to_string(),
        "attributes['resource.k8s.pod.uid'] != ''".to_string(),
    ];
    if let Some(cid) = cluster_identifier.map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push(format!(
            "attributes['resource.k8s.cluster.name'] = {}",
            ch_quote(cid)
        ));
    }
    let sql = format!(
        "SELECT DISTINCT attributes['resource.k8s.pod.uid'] AS podUid \
         FROM MetricItemV3 WHERE {} LIMIT {MAX_FINISHED_POD_UIDS}",
        clauses.join(" AND ")
    );
    let Ok(rows) = clickhouse.query_json_rows::<Value>(&sql).await else {
        return Vec::new();
    };
    rows.into_iter()
        .filter_map(|r| {
            r.get("podUid")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
        .collect()
}

/// Loads native metric units from PostgreSQL `"MetricType"` for `metric_names`.
pub async fn load_native_units_for_metrics(
    pool: &PgPool,
    project_id: Uuid,
    metric_names: &[String],
) -> HashMap<String, String> {
    if metric_names.is_empty() {
        return HashMap::new();
    }
    let rows = sqlx::query(
        r#"SELECT "name", "unit" FROM "MetricType"
           WHERE "projectId" = $1
             AND "name" = ANY($2::text[])
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(metric_names)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut out = HashMap::new();
    for row in rows {
        let name: Option<String> = row.try_get("name").ok();
        let unit: Option<String> = row.try_get("unit").ok().flatten();
        if let (Some(n), Some(u)) = (name, unit) {
            let trimmed = u.trim();
            if !trimmed.is_empty() {
                out.insert(n, trimmed.to_string());
            }
        }
    }
    out
}

/// Builds the distribution-aware ClickHouse SQL query for `MetricItemV3` (`#14431` Finding 2),
/// supporting `Avg`, `Sum`, `Count`, `Min`, `Max`, `P50`, `P75`, `P90`, `P95`, `P99`,
/// `groupByAttributeKeys`, and `aggregatesWholeWindow` (single `Total` bucket).
///
/// Uses the exact `MetricItemV3` column names (`explicitBounds`, `scale`, `positiveOffset`,
/// `positiveBucketCounts`, `bucketCounts`, `summaryQuantiles`, `summaryValues`).
pub fn build_distribution_metric_sql(
    where_clauses: &[String],
    agg_type: Option<&str>,
    group_by: &[String],
    bucket_secs: Option<i64>,
    now: DateTime<Utc>,
) -> String {
    let agg_norm = agg_type
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "avg".to_string());

    let percentile_level: Option<f64> = match agg_norm.as_str() {
        "p50" => Some(0.50),
        "p75" => Some(0.75),
        "p90" => Some(0.90),
        "p95" => Some(0.95),
        "p99" => Some(0.99),
        _ => None,
    };

    let mut all_where = where_clauses.to_vec();
    all_where.push(METRIC_ROW_HAS_VALUE_SQL.to_string());
    let where_sql = all_where.join(" AND ");

    let bucket_expr = match bucket_secs {
        Some(secs) => format!(
            "toUnixTimestamp64Milli(toDateTime64(toStartOfInterval(time, INTERVAL {secs} second), 3, 'UTC'))"
        ),
        None => format!("{}", now.timestamp_millis()),
    };

    if let Some(level) = percentile_level {
        let fanout = format!(
            "multiIf(\
                metricPointType = 'Histogram' AND notEmpty(bucketCounts), \
                arrayMap(i -> tuple(\
                    multiIf(\
                        empty(explicitBounds), toFloat64(coalesce(value, sum, 0)), \
                        i = 1, explicitBounds[1] / 2.0, \
                        i > length(explicitBounds), explicitBounds[length(explicitBounds)] * 1.5, \
                        (explicitBounds[i - 1] + explicitBounds[i]) / 2.0\
                    ), \
                    toFloat64(bucketCounts[i])\
                ), arrayEnumerate(bucketCounts)), \
                metricPointType = 'ExponentialHistogram' AND notEmpty(positiveBucketCounts), \
                arrayMap(i -> tuple(\
                    pow(pow(2.0, pow(2.0, -toFloat64(coalesce(scale, 0)))), toFloat64(coalesce(positiveOffset, 0)) + toFloat64(i) - 0.5), \
                    toFloat64(positiveBucketCounts[i])\
                ), arrayEnumerate(positiveBucketCounts)), \
                metricPointType = 'Summary' AND notEmpty(summaryQuantiles) AND length(summaryQuantiles) = length(summaryValues), \
                [tuple(toFloat64(summaryValues[if(arrayFirstIndex(q -> q >= {level}, summaryQuantiles) > 0, arrayFirstIndex(q -> q >= {level}, summaryQuantiles), length(summaryValues))]), 1.0)], \
                isNotNull(value), [tuple(toFloat64(value), 1.0)], \
                isNotNull(sum) AND coalesce(count, 0) > 0, [tuple(toFloat64(sum) / toFloat64(count), toFloat64(count))], \
                CAST([], 'Array(Tuple(Float64, Float64))')\
            )"
        );

        let mut inner_cols = vec![format!("{bucket_expr} AS bucketMs")];
        let mut outer_select = vec![
            "bucketMs".to_string(),
            format!(
                "quantileExactWeighted({level})(__pcl_pair.1, toUInt64(greatest(0, toInt64(round(__pcl_pair.2))))) AS aggVal"
            ),
        ];
        let mut group_cols = vec!["bucketMs".to_string()];
        for (idx, attr_key) in group_by.iter().enumerate() {
            let alias = format!("g_{idx}");
            inner_cols.push(format!("attributes[{}] AS {alias}", ch_quote(attr_key)));
            outer_select.push(alias.clone());
            group_cols.push(alias);
        }
        return format!(
            "SELECT {} FROM (SELECT {}, arrayJoin({fanout}) AS __pcl_pair FROM MetricItemV3 WHERE {where_sql}) \
             WHERE __pcl_pair.2 > 0 \
             GROUP BY {} ORDER BY bucketMs DESC LIMIT {MAX_METRIC_QUERY_ROWS}",
            outer_select.join(", "),
            inner_cols.join(", "),
            group_cols.join(", "),
        );
    }

    let agg_expr = match agg_norm.as_str() {
        "sum" => "sum(toFloat64(coalesce(sum, value, 0)))",
        "count" => "toFloat64(sum(coalesce(count, 1)))",
        "min" | "minimum" | "minimum value" => {
            "min(multiIf(isNotNull(min), toFloat64(min), isNotNull(sum) AND coalesce(count, 0) > 0, toFloat64(sum) / toFloat64(count), toFloat64(value)))"
        }
        "max" | "maximum" | "maximum value" => {
            "max(multiIf(isNotNull(max), toFloat64(max), isNotNull(sum) AND coalesce(count, 0) > 0, toFloat64(sum) / toFloat64(count), toFloat64(value)))"
        }
        // Avg (weighted mean for histograms, plain avg for scalar rows)
        _ => "if(sum(coalesce(count, 0)) > 0, sum(toFloat64(coalesce(sum, value, 0))) / toFloat64(sum(coalesce(count, 0))), avg(toFloat64(value)))",
    };

    let mut select_cols = vec![
        format!("{bucket_expr} AS bucketMs"),
        format!("{agg_expr} AS aggVal"),
    ];
    let mut group_cols = vec!["bucketMs".to_string()];
    for (idx, attr_key) in group_by.iter().enumerate() {
        let alias = format!("g_{idx}");
        select_cols.push(format!("attributes[{}] AS {alias}", ch_quote(attr_key)));
        group_cols.push(alias);
    }
    format!(
        "SELECT {} FROM MetricItemV3 WHERE {where_sql} GROUP BY {} ORDER BY bucketMs DESC LIMIT {MAX_METRIC_QUERY_ROWS}",
        select_cols.join(", "),
        group_cols.join(", "),
    )
}

/// Scalar fallback SQL when running against minimal test `MetricItemV3` tables that
/// lack histogram columns (`count`, `sum`, `bucketCounts`, `explicitBounds`).
pub fn build_scalar_metric_sql(
    where_clauses: &[String],
    agg_type: Option<&str>,
    group_by: &[String],
    bucket_secs: Option<i64>,
    now: DateTime<Utc>,
) -> String {
    let agg_norm = agg_type
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "avg".to_string());
    let agg_expr = match agg_norm.as_str() {
        "sum" => "sum(value)",
        "min" | "minimum" | "minimum value" => "min(value)",
        "max" | "maximum" | "maximum value" => "max(value)",
        "count" => "toFloat64(count())",
        "p50" => "quantile(0.5)(value)",
        "p75" => "quantile(0.75)(value)",
        "p90" => "quantile(0.9)(value)",
        "p95" => "quantile(0.95)(value)",
        "p99" => "quantile(0.99)(value)",
        _ => "avg(value)",
    };
    let mut all_where = where_clauses.to_vec();
    all_where.push("value IS NOT NULL".to_string());
    let bucket_expr = match bucket_secs {
        Some(secs) => format!(
            "toUnixTimestamp64Milli(toDateTime64(toStartOfInterval(time, INTERVAL {secs} second), 3, 'UTC'))"
        ),
        None => format!("{}", now.timestamp_millis()),
    };
    let mut select_cols = vec![
        format!("{bucket_expr} AS bucketMs"),
        format!("{agg_expr} AS aggVal"),
    ];
    let mut group_cols = vec!["bucketMs".to_string()];
    for (idx, attr_key) in group_by.iter().enumerate() {
        let alias = format!("g_{idx}");
        select_cols.push(format!("attributes[{}] AS {alias}", ch_quote(attr_key)));
        group_cols.push(alias);
    }
    format!(
        "SELECT {} FROM MetricItemV3 WHERE {} GROUP BY {} ORDER BY bucketMs DESC LIMIT {MAX_METRIC_QUERY_ROWS}",
        select_cols.join(", "),
        all_where.join(" AND "),
        group_cols.join(", "),
    )
}

/// Converts a series' values from `native_unit` to `legend_unit` when both are known
/// and compatible (`MetricResultUnitConverter.ts`).
pub fn convert_value_for_legend(
    value: f64,
    native_unit: Option<&str>,
    legend_unit: Option<&str>,
) -> f64 {
    match (native_unit, legend_unit) {
        (Some(from), Some(to)) => convert_metric_unit(value, Some(from), Some(to)),
        _ => value,
    }
}

/// Injects absent series (empty `aggregatedResults`) into `series_breakdown` for
/// expected resources in PG that emitted no metrics during the window
/// (`HostAbsenceSeries.ts`, `IoTDeviceAbsenceSeries.ts`, fleet-level absence).
pub async fn load_absent_series_labels(
    pool: &PgPool,
    project_id: Uuid,
    absence_kind: &AbsenceKind,
    group_by: &[String],
    now: DateTime<Utc>,
) -> Vec<(String, Map<String, Value>)> {
    if group_by.len() != 1 {
        return Vec::new();
    }
    let key = group_by[0].as_str();
    let seen_cutoff = now - ChronoDuration::hours(24);

    let (expected_values, target_key): (Vec<String>, &str) = match absence_kind {
        AbsenceKind::Host
            if matches!(
                key,
                "resource.host.name" | "host.name" | "oneuptime.host.name"
            ) =>
        {
            let vals: Vec<String> = sqlx::query_scalar(
                r#"SELECT "hostIdentifier" FROM "Host"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND COALESCE("isArchived", false) = false
                     AND "lastSeenAt" >= $2
                     AND "hostIdentifier" IS NOT NULL
                   ORDER BY "hostIdentifier" ASC
                   LIMIT $3"#,
            )
            .bind(project_id)
            .bind(seen_cutoff)
            .bind(MAX_ABSENT_SERIES as i64)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            (vals, key)
        }
        AbsenceKind::IoTDevice { fleet_identifier }
            if matches!(key, "device.id" | "resource.device.id") =>
        {
            // IoTDeviceAbsenceSeries: active non-deleted credentials for the fleet, NO 24h aging!
            let vals: Vec<String> = sqlx::query_scalar(
                r#"SELECT c."externalId"
                   FROM "IoTDeviceCredential" c
                   INNER JOIN "IoTFleet" f ON f."_id" = c."iotFleetId"
                   WHERE c."projectId" = $1
                     AND c."deletedAt" IS NULL
                     AND COALESCE(c."isEnabled", true) = true
                     AND f."deletedAt" IS NULL
                     AND LOWER(f."name") = LOWER($2)
                     AND c."externalId" IS NOT NULL
                   ORDER BY c."externalId" ASC
                   LIMIT $3"#,
            )
            .bind(project_id)
            .bind(fleet_identifier)
            .bind(MAX_ABSENT_SERIES as i64)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            (vals, key)
        }
        AbsenceKind::KubernetesCluster if key == "resource.k8s.cluster.name" => (
            query_fleet_ids(pool, project_id, "KubernetesCluster", "clusterIdentifier").await,
            key,
        ),
        AbsenceKind::DockerHost
            if matches!(
                key,
                "oneuptime.docker.host.name"
                    | "resource.oneuptime.docker.host.name"
                    | "resource.host.name"
                    | "host.name"
            ) =>
        {
            (
                query_fleet_ids(pool, project_id, "DockerHost", "hostIdentifier").await,
                key,
            )
        }
        AbsenceKind::PodmanHost
            if matches!(
                key,
                "oneuptime.podman.host.name"
                    | "resource.oneuptime.podman.host.name"
                    | "resource.host.name"
                    | "host.name"
            ) =>
        {
            (
                query_fleet_ids(pool, project_id, "PodmanHost", "hostIdentifier").await,
                key,
            )
        }
        AbsenceKind::DockerSwarmCluster if key == "resource.docker.swarm.cluster.name" => (
            query_fleet_ids(pool, project_id, "DockerSwarmCluster", "name").await,
            key,
        ),
        AbsenceKind::ProxmoxCluster if key == "resource.proxmox.cluster.name" => (
            query_fleet_ids(pool, project_id, "ProxmoxCluster", "name").await,
            key,
        ),
        AbsenceKind::OpenStackCloud if key == "resource.openstack.cloud.name" => (
            query_fleet_ids(pool, project_id, "OpenStackCloud", "name").await,
            key,
        ),
        AbsenceKind::VmwareVCenter if key == "resource.vmware.vcenter.name" => (
            query_fleet_ids(pool, project_id, "VMwareVCenter", "name").await,
            key,
        ),
        AbsenceKind::XcpNgPool if key == "resource.xcp_ng.pool.id" => (
            query_fleet_ids(pool, project_id, "XcpNgPool", "poolIdentifier").await,
            key,
        ),
        AbsenceKind::CephCluster if key == "resource.ceph.cluster.name" => (
            query_fleet_ids(pool, project_id, "CephCluster", "name").await,
            key,
        ),
        AbsenceKind::StorageArray if key == "resource.storage.array.name" => (
            query_fleet_ids(pool, project_id, "StorageArray", "name").await,
            key,
        ),
        _ => return Vec::new(),
    };

    let mut out = Vec::new();
    for val in expected_values {
        let trimmed = val.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut labels = Map::new();
        labels.insert(target_key.to_string(), Value::String(trimmed.to_string()));
        let fp = compute_series_fingerprint(&labels);
        out.push((fp, labels));
    }
    out
}

async fn query_fleet_ids(
    pool: &PgPool,
    project_id: Uuid,
    table: &'static str,
    col: &'static str,
) -> Vec<String> {
    let sql = format!(
        r#"SELECT "{col}" FROM "{table}"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", false) = false
             AND "{col}" IS NOT NULL
           ORDER BY "{col}" ASC
           LIMIT $2"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(MAX_ABSENT_SERIES as i64)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
}

/// Checks if any enabled criteria on `step` uses an anomaly filter (`Anomalously High`,
/// `Anomalously Low`, `Anomalous`) and returns the max configured `windowDays` (default 14).
pub fn step_anomaly_window_days(step: &Map<String, Value>) -> Option<i64> {
    let instances = step
        .get("monitorCriteria")
        .and_then(|mc| mc.pointer("/value/monitorCriteriaInstanceArray"))
        .and_then(Value::as_array)?;
    let mut max_days: Option<i64> = None;
    for inst in instances {
        let Some(c) = inst.get("value").and_then(Value::as_object) else {
            continue;
        };
        if c.get("isEnabled") == Some(&Value::Bool(false)) {
            continue;
        }
        for key in ["filters", "recoveryFilters"] {
            if let Some(arr) = c.get(key).and_then(Value::as_array) {
                for f in arr {
                    let ft = f.get("filterType").and_then(Value::as_str).unwrap_or("");
                    if matches!(ft, "Anomalously High" | "Anomalously Low" | "Anomalous") {
                        let days = f
                            .pointer("/metricMonitorOptions/anomalyDetection/windowDays")
                            .or_else(|| f.pointer("/anomalyOptions/windowDays"))
                            .or_else(|| {
                                f.pointer("/metricMonitorOptions/anomalyOptions/windowDays")
                            })
                            .and_then(|v| {
                                v.as_i64().or_else(|| v.as_f64().map(|n| n.round() as i64))
                            })
                            .unwrap_or(14)
                            .clamp(1, MAX_ANOMALY_WINDOW_DAYS);
                        max_days = Some(max_days.map_or(days, |prev| prev.max(days)));
                    }
                }
            }
        }
    }
    max_days
}

/// Queries earlier-days baseline samples from ClickHouse `MetricItemV3` (with `MetricBaselineHourly`
/// MV support using `to_stored_hour_of_week`) for a metric query, computing [`LearnedBaseline`].
/// Always strictly excludes the judged day (`time < start_of_judged_day`) to prevent self-contamination.
pub async fn fetch_metric_anomaly_baseline(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    metric_name: &str,
    where_clauses: &[String],
    window_days: i64,
    now: DateTime<Utc>,
) -> Option<LearnedBaseline> {
    let judged_day_start = now.date_naive().and_hms_opt(0, 0, 0)?.and_utc();
    let history_start =
        judged_day_start - ChronoDuration::days(window_days.clamp(1, MAX_ANOMALY_WINDOW_DAYS));
    let iso_hour = iso_hour_of_week(now);
    let stored_hour = to_stored_hour_of_week(iso_hour);

    // 1. Try raw earlier-days same-hour-of-week readings matching the exact monitor scope/filters!
    //    (Using `((toDayOfWeek(time) - 1) * 24 + toHour(time))` matches ISO Monday=1..Sunday=7 -> 0..167,
    //     or equivalently same `toHour(time)` across earlier days when < 2 weeks of data exist.)
    let mut clauses = where_clauses.to_vec();
    clauses.retain(|c| {
        !c.starts_with("time >=") && !c.starts_with("time <=") && !c.starts_with("time < ")
    });
    clauses.push(format!("time >= {}", ch_ts(history_start)));
    clauses.push(format!("time < {}", ch_ts(judged_day_start)));
    clauses.push("value IS NOT NULL".to_string());

    let sql = format!(
        "SELECT toFloat64(value) AS v, \
                toDate(time) AS d, \
                toUInt8((toDayOfWeek(time) - 1) * 24 + toHour(time)) AS isoHour \
         FROM MetricItemV3 \
         WHERE {} \
         ORDER BY time ASC LIMIT 50000",
        clauses.join(" AND ")
    );
    if let Ok(rows) = clickhouse.query_json_rows::<Value>(&sql).await {
        let mut same_hour_vals = Vec::new();
        let mut same_hour_weeks: HashSet<(i32, u32)> = HashSet::new();
        let mut all_earlier_vals = Vec::new();
        let mut all_earlier_weeks: HashSet<(i32, u32)> = HashSet::new();

        for row in rows {
            let Some(v) = row
                .get("v")
                .and_then(|x| x.as_f64().or_else(|| x.as_str()?.parse::<f64>().ok()))
                .filter(|x| x.is_finite())
            else {
                continue;
            };
            let day_str = row.get("d").and_then(Value::as_str).unwrap_or("");
            let wk = chrono::NaiveDate::parse_from_str(day_str, "%Y-%m-%d")
                .ok()
                .map(|d| {
                    let iw = d.iso_week();
                    (iw.year(), iw.week())
                });
            let row_hour = row
                .get("isoHour")
                .and_then(|x| x.as_u64().or_else(|| x.as_str()?.parse::<u64>().ok()))
                .map(|h| h as u8);
            all_earlier_vals.push(v);
            if let Some(w) = wk {
                all_earlier_weeks.insert(w);
            }
            if row_hour == Some(iso_hour) {
                same_hour_vals.push(v);
                if let Some(w) = wk {
                    same_hour_weeks.insert(w);
                }
            }
        }

        if same_hour_vals.len() >= 5 {
            return Some(build_baseline_from_samples(
                &same_hour_vals,
                same_hour_weeks.len() as u32,
                5,
            ));
        }
        if all_earlier_vals.len() >= 5 {
            return Some(build_baseline_from_samples(
                &all_earlier_vals,
                all_earlier_weeks.len() as u32,
                5,
            ));
        }
    }

    // 2. Fallback to MetricBaselineHourly MV using `to_stored_hour_of_week` (Monday=232..255).
    let mv_sql = format!(
        "SELECT countMerge(sampleCountState) AS cnt, \
                avgMerge(meanState) AS meanVal, \
                stddevPopMerge(stddevState) AS stdVal, \
                quantileBFloat16Merge(0.5)(medianState) AS medVal, \
                minMerge(minObsState) AS minVal, \
                maxMerge(maxObsState) AS maxVal, \
                uniqExact(toISOWeek(day)) AS weeks \
         FROM MetricBaselineHourly \
         WHERE projectId = {} \
           AND name = {} \
           AND hourOfWeek = {stored_hour} \
           AND day >= toDate({}) \
           AND day < toDate({})",
        ch_quote(&project_id.to_string()),
        ch_quote(metric_name),
        ch_quote(&history_start.format("%Y-%m-%d").to_string()),
        ch_quote(&judged_day_start.format("%Y-%m-%d").to_string()),
    );
    let rows = clickhouse.query_json_rows::<Value>(&mv_sql).await.ok()?;
    let row = rows.first()?;
    let cnt = row
        .get("cnt")
        .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse::<u64>().ok()))
        .unwrap_or(0);
    if cnt == 0 {
        return None;
    }
    let f = |k: &str| {
        row.get(k)
            .and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse::<f64>().ok()))
            .filter(|x| x.is_finite())
    };
    let mean = f("meanVal")?;
    let stddev = f("stdVal").unwrap_or(0.0).max(0.0);
    let median = f("medVal").unwrap_or(mean);
    let weeks = row
        .get("weeks")
        .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse::<u64>().ok()))
        .unwrap_or(0) as usize;
    Some(LearnedBaseline {
        sample_count: cnt,
        mean,
        stddev,
        median: Some(median),
        mad: Some(stddev / 1.4826),
        min: Some(f("minVal").unwrap_or(mean)),
        max: Some(f("maxVal").unwrap_or(mean)),
        earlier_weeks: weeks as u32,
        is_learning: cnt < 5,
        is_flat_history: stddev < 1e-12,
        level_variance: stddev * stddev,
    })
}

/// Queries earlier-days baseline counts (normalized to per-window rate) for Logs, Traces,
/// or Exceptions anomaly criteria (`CountAnomaly.ts`).
pub async fn fetch_count_anomaly_baseline(
    clickhouse: &ClickHouseClient,
    table: &str,
    time_col: &str,
    where_clauses: &[String],
    lookback_secs: i64,
    window_days: i64,
    now: DateTime<Utc>,
) -> Option<LearnedBaseline> {
    let judged_day_start = now.date_naive().and_hms_opt(0, 0, 0)?.and_utc();
    let history_start =
        judged_day_start - ChronoDuration::days(window_days.clamp(1, MAX_ANOMALY_WINDOW_DAYS));
    let bucket_secs = lookback_secs.max(60);

    let mut clauses = where_clauses.to_vec();
    clauses.retain(|c| {
        !c.starts_with(&format!("{time_col} >="))
            && !c.starts_with(&format!("{time_col} <="))
            && !c.starts_with(&format!("{time_col} < "))
    });
    clauses.push(format!("{time_col} >= {}", ch_ts(history_start)));
    clauses.push(format!("{time_col} < {}", ch_ts(judged_day_start)));

    let sql = format!(
        "SELECT toStartOfInterval({time_col}, INTERVAL {bucket_secs} second) AS b, \
                toFloat64(count()) AS cnt \
         FROM {table} \
         WHERE {} \
         GROUP BY b ORDER BY b ASC LIMIT 50000",
        clauses.join(" AND ")
    );
    let rows = clickhouse.query_json_rows::<Value>(&sql).await.ok()?;
    let mut vals: Vec<f64> = rows
        .iter()
        .filter_map(|r| {
            r.get("cnt")
                .and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse::<f64>().ok()))
                .filter(|x| x.is_finite())
        })
        .collect();
    if vals.is_empty() {
        return None;
    }
    let n = vals.len() as f64;
    let mean = vals.iter().sum::<f64>() / n;
    let variance = vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n;
    let stddev = variance.sqrt();
    vals.sort_by(|a, b| a.total_cmp(b));
    let median = if vals.len() % 2 == 1 {
        vals[vals.len() / 2]
    } else {
        (vals[vals.len() / 2 - 1] + vals[vals.len() / 2]) / 2.0
    };
    let mut abs_devs: Vec<f64> = vals.iter().map(|v| (v - median).abs()).collect();
    abs_devs.sort_by(|a, b| a.total_cmp(b));
    let mad = if abs_devs.len() % 2 == 1 {
        abs_devs[abs_devs.len() / 2]
    } else {
        (abs_devs[abs_devs.len() / 2 - 1] + abs_devs[abs_devs.len() / 2]) / 2.0
    };
    let min = vals.first().copied().unwrap_or(mean);
    let max = vals.last().copied().unwrap_or(mean);
    Some(LearnedBaseline {
        sample_count: vals.len() as u64,
        mean,
        stddev,
        median: Some(median),
        mad: Some(mad),
        min: Some(min),
        max: Some(max),
        earlier_weeks: 1,
        is_learning: vals.len() < 5,
        is_flat_history: stddev < 1e-12,
        level_variance: variance,
    })
}

/// Allowed `SecurityWatchlistField` column names on `SecurityEventItemV1`.
fn allowed_watchlist_column(field: &str) -> Option<(&'static str, bool)> {
    match field.trim() {
        "principalUser" => Some(("principalUser", false)),
        "principalHost" => Some(("principalHost", false)),
        "principalIp" => Some(("principalIp", false)),
        "targetUser" => Some(("targetUser", false)),
        "targetHost" => Some(("targetHost", false)),
        "targetIp" => Some(("targetIp", false)),
        "processName" => Some(("processName", false)),
        "observables" => Some(("observables", true)),
        _ => None,
    }
}

fn is_ipv4_cidr(raw: &str) -> bool {
    let Some((ip, prefix)) = raw.split_once('/') else {
        return false;
    };
    ip.parse::<Ipv4Addr>().is_ok() && prefix.parse::<u8>().is_ok_and(|p| p <= 32)
}

fn is_ipv6_cidr(raw: &str) -> bool {
    let Some((ip, prefix)) = raw.split_once('/') else {
        return false;
    };
    ip.parse::<Ipv6Addr>().is_ok() && prefix.parse::<u8>().is_ok_and(|p| p <= 128)
}

fn glob_to_sql_like(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len() + 4);
    for ch in pattern.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '%' => out.push_str("\\%"),
            '_' => out.push_str("\\_"),
            '*' => out.push('%'),
            '?' => out.push('_'),
            other => out.push(other),
        }
    }
    out
}

/// Compiles `securityEventsMonitor.watchlistFilters` by loading matching items from
/// PostgreSQL `"SecurityWatchlist"` / `"SecurityWatchlistItem"` and emitting exact
/// ClickHouse SQL predicates (supporting exact case-insensitive values, `*`/`?` wildcards,
/// IPv4/IPv6 CIDR ranges, scalar columns, `observables` array column, and `isNotOnList`).
pub async fn compile_security_watchlist_clauses(
    pool: &PgPool,
    project_id: Uuid,
    watchlist_filters: Option<&Value>,
) -> Vec<String> {
    let Some(Value::Array(filters)) = watchlist_filters else {
        return Vec::new();
    };
    let mut clauses = Vec::new();

    for wf in filters {
        let Some(obj) = wf.as_object() else {
            continue;
        };
        let Some(field) = non_empty_str(obj.get("field")) else {
            continue;
        };
        let Some((col, is_array)) = allowed_watchlist_column(field) else {
            tracing::warn!(
                field,
                "ignoring unrecognized security watchlist filter field"
            );
            continue;
        };
        let Some(wl_ref) = stored_id(obj.get("watchlist"))
            .or_else(|| non_empty_str(obj.get("watchlist")).map(ToString::to_string))
            .or_else(|| stored_id(obj.get("watchlistId")))
        else {
            continue;
        };
        let is_not_on_list = obj
            .get("isNotOnList")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let items = load_watchlist_items(pool, project_id, &wl_ref).await;
        let pred = build_watchlist_match_expr(col, is_array, &items);
        if is_not_on_list {
            clauses.push(format!("NOT ({pred})"));
        } else {
            clauses.push(pred);
        }
    }
    clauses
}

async fn load_watchlist_items(pool: &PgPool, project_id: Uuid, wl_ref: &str) -> Vec<String> {
    let watchlist_id: Option<Uuid> = if let Ok(uid) = Uuid::parse_str(wl_ref.trim()) {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "SecurityWatchlist"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(uid)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
    } else {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "SecurityWatchlist"
               WHERE "projectId" = $1 AND LOWER("name") = LOWER($2) AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(project_id)
        .bind(wl_ref.trim())
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
    };

    let Some(wl_id) = watchlist_id else {
        return Vec::new();
    };

    sqlx::query_scalar::<_, String>(
        r#"SELECT "value" FROM "SecurityWatchlistItem"
           WHERE "securityWatchlistId" = $1
             AND "projectId" = $2
             AND "deletedAt" IS NULL
             AND ("expiresAt" IS NULL OR "expiresAt" > NOW())
             AND "value" IS NOT NULL
           LIMIT 50000"#,
    )
    .bind(wl_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default()
}

pub fn build_watchlist_match_expr(col: &str, is_array: bool, items: &[String]) -> String {
    let mut exact: Vec<String> = Vec::new();
    let mut wildcards: Vec<String> = Vec::new();
    let mut ipv4_cidrs: Vec<String> = Vec::new();
    let mut ipv6_cidrs: Vec<String> = Vec::new();

    for raw in items {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_ipv4_cidr(trimmed) {
            ipv4_cidrs.push(trimmed.to_string());
        } else if is_ipv6_cidr(trimmed) {
            ipv6_cidrs.push(trimmed.to_string());
        } else if trimmed.contains('*') || trimmed.contains('?') {
            wildcards.push(trimmed.to_string());
        } else {
            exact.push(trimmed.to_ascii_lowercase());
        }
    }

    if exact.is_empty() && wildcards.is_empty() && ipv4_cidrs.is_empty() && ipv6_cidrs.is_empty() {
        return "0 = 1".to_string();
    }

    let target = if is_array { "__obs" } else { col };
    let mut parts: Vec<String> = Vec::new();
    if !exact.is_empty() {
        parts.push(format!("lower({target}) IN ({})", ch_in_list(&exact)));
    }
    for wc in &wildcards {
        let like_pat = glob_to_sql_like(wc);
        parts.push(format!("ilike({target}, {})", ch_quote(&like_pat)));
    }
    for cidr in &ipv4_cidrs {
        parts.push(format!(
            "(isIPv4String({target}) AND isIPAddressInRange({target}, {}))",
            ch_quote(cidr)
        ));
    }
    for cidr in &ipv6_cidrs {
        parts.push(format!(
            "(isIPv6String({target}) AND isIPAddressInRange({target}, {}))",
            ch_quote(cidr)
        ));
    }

    let inner = parts.join(" OR ");
    if is_array {
        format!("arrayExists(__obs -> ({inner}), {col})")
    } else {
        format!("({inner})")
    }
}

/// Serializes `LearnedBaseline` into the JSON shape consumed by `judge_metric_filter`.
pub fn metric_baseline_to_json(stats: &LearnedBaseline) -> Value {
    serde_json::to_value(stats).unwrap_or(Value::Null)
}

/// Serializes `LearnedBaseline` into the JSON shape consumed by `judge_log/trace/exception_filter`.
pub fn count_baseline_to_json(stats: &LearnedBaseline) -> Value {
    serde_json::to_value(stats).unwrap_or(Value::Null)
}
