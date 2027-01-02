//! Infrastructure & telemetry monitor resource scoping, lookback/bucket resolution,
//! distribution-aware ClickHouse metric SQL and absence-series injection (`#14431`).

use crate::criteria::stored_id;
use crate::criteria_types::monitor_type;
use crate::metric_eval::convert_metric_unit;
use crate::metric_zero_fill::{MetricCatalog, MetricCatalogEntry};
use crate::platform_filter_labels::{openstack_labels, storage_array_labels, FilterLabel};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    is_mutable_metric_name, measured_rows, resource_attribute_key, AggregationInterval,
    AggregationType, MeasuredFigure, MeasuredPoints, MeasuredSteps, PercentileSamples, Statement,
};
pub use ou_monitor_text::rolling_time::parse_rolling_time_seconds;
use ou_telemetry::canonicalize_entity_value;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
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

/// The table of all that is measured, but for what is corrected later ([`table_of_metric`]).
const METRIC_ROWS: &str = "MetricItemV3";

/// Maximum rows fetched per aggregated metric query, the newest ones.
pub const MAX_METRIC_QUERY_ROWS: usize = 100_000;
/// Whether a metric row holds a value: a marker that its series went stale holds none.
pub(crate) const METRIC_ROW_HAS_VALUE_SQL: &str = "(isNotNull(value) OR isNotNull(count) OR notEmpty(bucketCounts) OR notEmpty(positiveBucketCounts) OR notEmpty(summaryValues))";
/// The same of a minimal test table, whose rows are plain values.
pub(crate) const SCALAR_ROW_HAS_VALUE_SQL: &str = "value IS NOT NULL";
/// Until when the rows of a data point are kept.
const KEPT_UNTIL_SQL: &str = "toUnixTimestamp(max(retentionDate)) AS keptUntil";
const POD_UID_SQL: &str = "attributes['resource.k8s.pod.uid']";
/// The filter that takes every row with an attribute, whatever it holds.
pub(crate) const IS_PRESENT: &str = "NotNull";
/// Effective ClickHouse WHERE clauses and metadata resolved for a metric-backed monitor step.
#[derive(Debug, Clone, Default)]
pub struct ResolvedInfraScope {
    /// Additional ClickHouse SQL predicates (`attributes[...] = ...`, `primaryEntityId IN (...)`, etc.).
    pub sql_clauses: Vec<String>,
    /// The attributes those predicates compare, each with its filter as a page writes one. A
    /// query's own filter on one of them is left out: it may name the resource that the monitor
    /// watched before.
    pub applied_attributes: Map<String, Value>,
    /// What the telemetry of the one resource that the monitor watches calls it now.
    pub primary_identifier: Option<String>,
    /// Optional OpenStack neutron label aliasing (`id`->`network_id`, `name`->`network_name`).
    pub is_openstack: bool,
    /// The platform of a storage array (`purestorage.flasharray`, `dell.powermax` and so on).
    pub storage_system: Option<String>,
    /// What the monitor watches all of, when it names no single one.
    pub absence_kind: Option<AbsenceKind>,
}

/// A kind of resource that a monitor can watch all of: one that goes silent among them is told
/// from what is missing (`crate::silent_series`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbsenceKind {
    Host,
    /// A database whose collector sends its metrics.
    Database,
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
    IoTDevice {
        fleet_identifier: String,
    },
}

/// ClickHouse quote helper (`ou_db_ch::quote_clickhouse_string`).
pub fn ch_quote(raw: &str) -> String {
    ou_db_ch::quote_clickhouse_string(raw)
}

/// What a row says of the attribute `key`, '' when nothing: its own attribute, else that of its
/// resource. A key with `resource.` in front asks the resource alone. `attributes` is what the
/// statement calls the row's attributes.
pub(crate) fn attribute_of_row(attributes: &str, key: &str) -> String {
    let own = ch_quote(key);
    let Some(of_resource) = resource_attribute_key(key) else {
        return format!("{attributes}[{own}]");
    };
    let of_resource = ch_quote(&of_resource);
    format!(
        "if(mapContains({attributes}, {own}), {attributes}[{own}], {attributes}[{of_resource}])"
    )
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

const MINUTE_SECS: i64 = 60;
const HOUR_SECS: i64 = 60 * MINUTE_SECS;
const DAY_SECS: i64 = 24 * HOUR_SECS;
const WEEK_SECS: i64 = 7 * DAY_SECS;
/// What a month and a year are taken to last where their steps are not looked at one by one.
const MONTH_SECS: i64 = 30 * DAY_SECS;
const YEAR_SECS: i64 = 365 * DAY_SECS;

/// The width in seconds of the steps a window of time is read in: as wide as those of its chart
/// (`AggregationInterval::for_window`). A sum or a count is that of one step, so a threshold
/// means what it did when it was set only while the steps are those it was read from.
pub fn aggregation_bucket_seconds(lookback_secs: i64) -> i64 {
    let end = DateTime::from_timestamp(lookback_secs, 0).unwrap_or(DateTime::<Utc>::MAX_UTC);
    match AggregationInterval::for_window(DateTime::<Utc>::UNIX_EPOCH, end, None) {
        AggregationInterval::Minute | AggregationInterval::Total => MINUTE_SECS,
        AggregationInterval::FiveMinutes => 5 * MINUTE_SECS,
        AggregationInterval::FifteenMinutes => 15 * MINUTE_SECS,
        AggregationInterval::ThirtyMinutes => 30 * MINUTE_SECS,
        AggregationInterval::Hour => HOUR_SECS,
        AggregationInterval::Day => DAY_SECS,
        AggregationInterval::Week => WEEK_SECS,
        AggregationInterval::Month => MONTH_SECS,
        AggregationInterval::Year => YEAR_SECS,
    }
}

/// The longest that a step of this width lasts, in milliseconds: some months have 31 days, and
/// some years 366.
pub(crate) fn longest_bucket_ms(bucket_secs: i64) -> i64 {
    match bucket_secs {
        MONTH_SECS | YEAR_SECS => (bucket_secs + DAY_SECS) * 1_000,
        _ => bucket_secs * 1_000,
    }
}

/// The start of the step a row is in, or none for the rows of a window that is read as one
/// value. A week starts on Monday, a month and a year on their first day.
fn step_start_sql(bucket_secs: Option<i64>) -> Option<String> {
    let step = match bucket_secs? {
        WEEK_SECS => "1 WEEK".to_string(),
        MONTH_SECS => "1 MONTH".to_string(),
        YEAR_SECS => "1 YEAR".to_string(),
        secs => format!("{secs} SECOND"),
    };
    Some(format!(
        "toDateTime64(toStartOfInterval(time, INTERVAL {step}, 'UTC'), 3, 'UTC')"
    ))
}

/// The time a row is counted at, in milliseconds: the start of its step, or `read_at` for all
/// rows of a window that is read as one value.
fn bucket_ms_sql(bucket_secs: Option<i64>, read_at: DateTime<Utc>) -> String {
    match step_start_sql(bucket_secs) {
        Some(start) => format!("toUnixTimestamp64Milli({start})"),
        None => read_at.timestamp_millis().to_string(),
    }
}

/// The attributes a metric query is grouped by, each one once: those of `groupByAttributeKeys`,
/// as every monitor is saved, and those of the older `groupBy` and `groupByAttribute`.
///
/// `groupBy` can also hold `name` and `time`, which are columns there. As an attribute `name` is a
/// systemd unit, a container or a volume like any other.
pub fn extract_group_by_keys(query: Option<&Map<String, Value>>) -> Vec<String> {
    let Some(query) = query else {
        return Vec::new();
    };
    let of = |key: &str| query.get(key);
    let texts = |list: Option<&Value>| -> Vec<String> {
        let items = list.and_then(Value::as_array).into_iter().flatten();
        items
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    };
    let mut keys = texts(of("groupByAttributeKeys"));
    let mut of_columns = texts(of("groupBy"));
    let chosen = of("groupBy")
        .and_then(Value::as_object)
        .into_iter()
        .flatten();
    of_columns.extend(
        chosen
            .filter(|(_, is_chosen)| **is_chosen == Value::Bool(true))
            .map(|(column, _)| column.clone()),
    );
    of_columns.retain(|key| !matches!(attribute_name(key), "time" | "name"));
    keys.append(&mut of_columns);
    keys.extend(non_empty_str(of("groupByAttribute")).map(str::to_string));

    let mut seen = HashSet::new();
    keys.iter()
        .map(|key| attribute_name(key))
        .filter(|key| !key.is_empty() && seen.insert(*key))
        .map(str::to_string)
        .collect()
}

/// An attribute without the prefix that says it is one.
fn attribute_name(key: &str) -> &str {
    let key = key.trim();
    key.strip_prefix("attributes.").unwrap_or(key)
}

/// The resource a step watches, by what its telemetry calls it now, and the system a storage array
/// is. A step without a name watches every resource of its kind.
///
/// A step holds the name of its resource and the id it had when the step was saved
/// (`InfrastructureResourceBinding.ts`). The name is asked first, in any case, because the form
/// changes nothing else when another resource is picked. The id finds a resource that was renamed
/// since, and one that is not known at all is taken at its word.
pub(crate) async fn resolve_bound_resource_identifier(
    pool: &PgPool,
    project_id: Uuid,
    mtype: &str,
    cfg: &Map<String, Value>,
    identifier_field: &str,
) -> (Option<String>, Option<String>) {
    let storage_system = non_empty_str(cfg.get("storageSystem")).map(ToString::to_string);
    let Some(saved) = non_empty_str(cfg.get(identifier_field)) else {
        return (None, storage_system);
    };
    let (table, column, system) = match mtype {
        monitor_type::HOST => ("Host", "hostIdentifier", "NULL"),
        monitor_type::KUBERNETES => ("KubernetesCluster", "clusterIdentifier", "NULL"),
        monitor_type::DOCKER => ("DockerHost", "hostIdentifier", "NULL"),
        monitor_type::PODMAN => ("PodmanHost", "hostIdentifier", "NULL"),
        monitor_type::DOCKER_SWARM => ("DockerSwarmCluster", "name", "NULL"),
        monitor_type::PROXMOX => ("ProxmoxCluster", "name", "NULL"),
        monitor_type::OPENSTACK => ("OpenStackCloud", "name", "NULL"),
        monitor_type::VMWARE => ("VMwareVCenter", "name", "NULL"),
        monitor_type::XCP_NG => ("XcpNgPool", "poolIdentifier", "NULL"),
        monitor_type::CEPH => ("CephCluster", "name", "NULL"),
        monitor_type::STORAGE_ARRAY => ("StorageArray", "name", r#""storageSystem""#),
        monitor_type::IOT_DEVICE => ("IoTFleet", "name", "NULL"),
        _ => return (Some(saved.to_string()), storage_system),
    };
    let sql = format!(
        r#"SELECT "{column}", {system} FROM "{table}"
           WHERE "projectId" = $1 AND (lower("{column}") = lower($2) OR "_id" = $3)
             AND trim("{column}") <> '' AND "deletedAt" IS NULL
           ORDER BY (lower("{column}") = lower($2)) DESC, ("_id" = $3) DESC, "createdAt" DESC
           LIMIT 1"#
    );
    let found: Result<Option<(String, Option<String>)>, sqlx::Error> =
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(saved)
            .bind(stored_id(cfg.get("resourceId")).and_then(|id| Uuid::parse_str(&id).ok()))
            .fetch_optional(pool)
            .await;
    match found {
        Ok(Some((name, system))) => {
            let system = system.filter(|system| !system.trim().is_empty());
            return (Some(name.trim().to_string()), system.or(storage_system));
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(%error, "Could not read the resource that a {mtype} monitor watches.");
        }
    }
    (Some(saved.to_string()), storage_system)
}

fn add_scope_eq(scope: &mut ResolvedInfraScope, key: &str, val: &str) {
    scope
        .sql_clauses
        .push(format!("attributes[{}] = {}", ch_quote(key), ch_quote(val)));
    scope
        .applied_attributes
        .insert(key.to_string(), Value::from(val));
}

/// Narrows what is read to what the filters of a step name, each by its label. Of two filters on
/// one label the later one counts: no row has two values for it.
fn add_filters<'a>(
    scope: &mut ResolvedInfraScope,
    filters: Option<&Map<String, Value>>,
    labels: impl IntoIterator<Item = &'a FilterLabel>,
) {
    let named: BTreeMap<&str, &str> = labels
        .into_iter()
        .filter_map(|(filter, label)| Some((label.as_str(), non_empty_str(filters?.get(filter))?)))
        .collect();
    for (label, name) in named {
        add_scope_eq(scope, label, name);
    }
}

/// The filter for one of these names, whatever its case, that a page writes: a pattern each.
fn any_name(patterns: Vec<String>) -> Value {
    json!({ "_type": "Wildcard", "value": patterns })
}

/// A name as a pattern that stands for nothing else.
fn literal_pattern(name: &str) -> String {
    let mut pattern = String::with_capacity(name.len());
    for character in name.chars() {
        if matches!(character, '\\' | '*' | '?') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern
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
                scope.sql_clauses.push(of_services(&service_ids));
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
                .map(|name| canonicalize_entity_value(&name))
                .filter(|name| !name.is_empty())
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
                .map(|name| canonicalize_entity_value(&name))
                .filter(|name| !name.is_empty())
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
                    scope.applied_attributes.insert(
                        "resource.docker.swarm.service.name".to_string(),
                        json!({ "_type": IS_PRESENT, "value": null }),
                    );
                }
                if let Some(img) = non_empty_str(rf.get("containerImage")) {
                    let names = docker_swarm_image_names(img);
                    let patterns = names.iter().flat_map(|name| {
                        let name = literal_pattern(name);
                        [name.clone(), format!("{name}@*")]
                    });
                    scope.applied_attributes.insert(
                        "resource.container.image.name".to_string(),
                        any_name(patterns.collect()),
                    );
                    scope.sql_clauses.push(docker_swarm_image_clause(&names));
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
            let filters = cfg.get("resourceFilters").and_then(Value::as_object);
            let region = filters.and_then(|filters| filters.get("regionName"));
            if let Some(region) = non_empty_str(region) {
                add_scope_eq(scope, "openstack.region.name", region);
            }
            add_filters(scope, filters, openstack_labels(metric_name));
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
            let filters = cfg.get("resourceFilters").and_then(Value::as_object);
            let labels = storage_array_labels(storage_sys.as_deref(), metric_name);
            add_filters(scope, filters, labels);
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
                scope.applied_attributes.insert(
                    "resource.iot.fleet.name".to_string(),
                    any_name(vec![literal_pattern(&fleet)]),
                );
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

/// What Swarm calls an image, before the digest it pins it to. One that is typed without a tag
/// runs as the latest; one typed with a digest is known by that, and has none added.
fn docker_swarm_image_names(typed: &str) -> Vec<String> {
    let name = match typed.rsplit_once('@') {
        Some((name, digest)) if !name.is_empty() && is_image_digest(digest) => name,
        _ => typed,
    };
    let has_tag = name
        .rsplit('/')
        .next()
        .is_some_and(|last| last.contains(':'));
    let latest = (name == typed && !has_tag).then(|| format!("{name}:latest"));
    std::iter::once(name.to_string()).chain(latest).collect()
}

/// Whether what follows the `@` of an image is a digest: `sha256:0123...`.
fn is_image_digest(text: &str) -> bool {
    text.split_once(':').is_some_and(|(algorithm, encoded)| {
        !algorithm.is_empty()
            && !encoded.is_empty()
            && !encoded.contains(':')
            && !text.contains('/')
    })
}

fn docker_swarm_image_clause(names: &[String]) -> String {
    let parts: Vec<String> = names
        .iter()
        .flat_map(|name| {
            [
                format!(
                    "attributes['resource.container.image.name'] = {}",
                    ch_quote(name)
                ),
                format!(
                    "startsWith(attributes['resource.container.image.name'], {})",
                    ch_quote(&format!("{name}@"))
                ),
            ]
        })
        .collect();
    format!("({})", parts.join(" OR "))
}

/// The pods of a cluster that had finished, as their phase says: Succeeded (3) or Failed (4). The
/// cluster still reports what their containers requested, though nothing holds it for them any
/// more (`KubernetesFinishedPods.ts`).
#[derive(Debug, Clone)]
pub(crate) struct FinishedPods {
    /// What the rows of such phases are told by, but for their time.
    phases: String,
}

impl FinishedPods {
    /// `None` for a metric in which a finished pod counts like any other.
    pub(crate) fn not_counted_in(
        metric_name: &str,
        project_id: Uuid,
        cluster: Option<&str>,
    ) -> Option<Self> {
        if !matches!(
            metric_name,
            "k8s.container.cpu_request" | "k8s.container.memory_request"
        ) {
            return None;
        }
        let project = ch_quote(&project_id.to_string());
        let mut phases = format!(
            "projectId = {project} AND name = 'k8s.pod.phase' AND value >= 3 AND value <= 4 \
             AND {POD_UID_SQL} != ''"
        );
        if let Some(cluster) = cluster {
            let of_cluster = ch_quote(cluster);
            phases += &format!(" AND attributes['resource.k8s.cluster.name'] = {of_cluster}");
        }
        Some(Self { phases })
    }

    /// The condition that leaves out the pods that had finished by the end of a window, which is
    /// a condition on `time`.
    pub(crate) fn left_out_of_window(&self, window: &str) -> String {
        format!(
            "{POD_UID_SQL} GLOBAL NOT IN (\
                SELECT {POD_UID_SQL} FROM MetricItemV3 WHERE {} AND {window})",
            self.phases
        )
    }

    /// The same for each of several hours: what had finished in one was running in an earlier one.
    pub(crate) fn left_out_of_hours(&self, hours: &str) -> String {
        format!(
            "({POD_UID_SQL}, toStartOfHour(time)) GLOBAL NOT IN (\
                SELECT {POD_UID_SQL}, toStartOfHour(time) FROM MetricItemV3 \
                WHERE {} AND {hours})",
            self.phases
        )
    }
}

/// What the project's catalogue (`MetricType`) says of the metrics a step reads: the unit of each
/// and what its points count. Empty when it cannot be read: values are then compared as they are,
/// and nothing is taken for 0.
pub(crate) async fn load_metric_catalog(
    pool: &PgPool,
    project_id: Uuid,
    metric_names: &[String],
) -> MetricCatalog {
    if metric_names.is_empty() {
        return MetricCatalog::default();
    }
    let rows = sqlx::query(
        r#"SELECT "name", "unit", "isMonotonic", "aggregationTemporality" FROM "MetricType"
           WHERE "projectId" = $1
             AND "name" = ANY($2::text[])
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(metric_names)
    .fetch_all(pool)
    .await;
    let rows = rows.unwrap_or_else(|err| {
        tracing::warn!(error = %err, "Could not read the units of a monitor's metrics.");
        Vec::new()
    });
    rows.iter()
        .filter_map(|row| {
            let unit: Option<String> = row.try_get("unit").ok()?;
            let unit = unit.map(|unit| unit.trim().to_string());
            let entry = MetricCatalogEntry {
                unit: unit.filter(|unit| !unit.is_empty()),
                is_monotonic: row.try_get("isMonotonic").ok()?,
                aggregation_temporality: row.try_get("aggregationTemporality").ok()?,
            };
            Some((row.try_get("name").ok()?, entry))
        })
        .collect()
}

/// The rows of a metric that a statement reads.
#[derive(Debug, Clone, Copy)]
pub struct MetricRows<'a> {
    /// The metric they are of: a percentile of a Prometheus histogram's buckets is told by it.
    pub metric_name: &'a str,
    /// What they are taken by, but for their time. Whose they are comes first.
    pub conditions: &'a [String],
    /// When the time they are from begins, on each of the days it is read of.
    pub starts: &'a [DateTime<Utc>],
    /// How long that time is.
    pub lasting: Duration,
    /// Whether only what each series said last in every time bucket counts.
    pub only_latest: bool,
}

impl MetricRows<'_> {
    /// What `aggregation` is worked out from: of a histogram that is sent as running totals, what
    /// was measured in each time bucket.
    fn measured(
        &self,
        aggregation: AggregationType,
        bucket_secs: Option<i64>,
        kept: &[&str],
    ) -> String {
        let has_value = METRIC_ROW_HAS_VALUE_SQL.to_string();
        let asked = |conditions: &[String]| -> String {
            let conditions = conditions.iter();
            conditions.map(|one| format!(" AND {one}")).collect()
        };
        // The attributes of a point take the longest to read, and are among the others.
        let (whose, others) = self.conditions.split_at(self.conditions.len().min(1));
        let others = [others, &[has_value]].concat();
        let points = MeasuredPoints::of_each_day(
            Statement::from_sql(METRIC_ROWS),
            &Statement::from_sql(asked(whose)),
            Statement::from_sql(asked(&others)),
            self.starts,
            self.lasting,
        );
        let start = step_start_sql(bucket_secs).map(Statement::from_sql);
        let steps = match &start {
            // Which points a series sent last is only told where each is by itself.
            _ if self.only_latest => MeasuredSteps::Points,
            Some(start) => MeasuredSteps::From(start),
            None => MeasuredSteps::Whole,
        };
        let figure = MeasuredFigure::of(aggregation, self.metric_name);
        measured_rows(&points, steps, figure, kept).sql
    }
}

/// Builds the distribution-aware ClickHouse SQL query for `MetricItemV3` (`#14431` Finding 2),
/// supporting `Avg`, `Sum`, `Count`, `Min`, `Max`, `P50`, `P75`, `P90`, `P95`, `P99`,
/// `groupByAttributeKeys`, and `aggregatesWholeWindow` (single `Total` bucket).
///
/// Uses the exact `MetricItemV3` column names (`explicitBounds`, `scale`, `positiveOffset`,
/// `positiveBucketCounts`, `bucketCounts`, `summaryQuantiles`, `summaryValues`).
pub fn build_distribution_metric_sql(
    rows: &MetricRows<'_>,
    agg_type: Option<&str>,
    group_by: &[String],
    bucket_secs: Option<i64>,
    now: DateTime<Utc>,
) -> String {
    let data_points = distribution_metric_select(rows, agg_type, group_by, bucket_secs, now, false);
    format!("{data_points} ORDER BY bucketMs DESC LIMIT {MAX_METRIC_QUERY_ROWS}")
}

/// The data points [`build_distribution_metric_sql`] reads, all of them and in no order: each as
/// `aggVal` at `bucketMs`, with the attributes it is grouped by as `g_0`, `g_1` and so on. With
/// `reads_kept_until` each also says until when its rows are kept, as `keptUntil`.
pub(crate) fn distribution_metric_select(
    rows: &MetricRows<'_>,
    agg_type: Option<&str>,
    group_by: &[String],
    bucket_secs: Option<i64>,
    now: DateTime<Utc>,
    reads_kept_until: bool,
) -> String {
    let aggregation = distribution_aggregation(agg_type);
    let mut kept = Vec::new();
    if !group_by.is_empty() {
        kept.push("attributes");
    }
    if reads_kept_until {
        kept.push("retentionDate");
    }
    let measured = rows.measured(aggregation, bucket_secs, &kept);
    let latest = if rows.only_latest {
        let latest = latest_reading_clause(&measured, group_by, bucket_secs, now);
        format!(" WHERE {latest}")
    } else {
        String::new()
    };
    let bucket_expr = bucket_ms_sql(bucket_secs, now);

    if let Some(level) = aggregation.percentile_level() {
        let samples = PercentileSamples::of_metric(rows.metric_name, level);
        let mut read = vec!["time".to_string(), samples.select];
        let mut select_cols = vec![
            format!("{bucket_expr} AS bucketMs"),
            format!("{} AS aggVal", PercentileSamples::percentile(level)),
        ];
        let mut group_cols = vec!["bucketMs".to_string()];
        for (idx, attr_key) in group_by.iter().enumerate() {
            let alias = format!("g_{idx}");
            let value = attribute_of_row("__series", attr_key);
            select_cols.push(format!("{value} AS {alias}"));
            group_cols.push(alias);
        }
        if reads_kept_until {
            // The buckets of a scrape can arrive in several requests, each kept from its own time.
            let kept = match samples.scrape {
                Some(_) => "max(retentionDate)",
                None => "retentionDate",
            };
            read.push(format!("{kept} AS __kept"));
            select_cols.push("toUnixTimestamp(max(__kept)) AS keptUntil".to_string());
        }
        let by_scrape = samples
            .scrape
            .map(|scrape| format!(" GROUP BY {scrape}, time"))
            .unwrap_or_default();
        return format!(
            "SELECT {} FROM (SELECT {} FROM {measured}{latest}{by_scrape}) \
             ARRAY JOIN __samples AS __sample WHERE {} GROUP BY {}",
            select_cols.join(", "),
            read.join(", "),
            PercentileSamples::COUNTED,
            group_cols.join(", "),
        );
    }

    let agg_expr = match aggregation {
        AggregationType::Sum => "sum(toFloat64(coalesce(sum, value, 0)))",
        AggregationType::Count => "toFloat64(sum(coalesce(count, 1)))",
        AggregationType::Min => {
            "min(multiIf(isNotNull(min), toFloat64(min), isNotNull(sum) AND coalesce(count, 0) > 0, toFloat64(sum) / toFloat64(count), toFloat64(value)))"
        }
        AggregationType::Max => {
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
        let value = attribute_of_row("attributes", attr_key);
        select_cols.push(format!("{value} AS {alias}"));
        group_cols.push(alias);
    }
    if reads_kept_until {
        select_cols.push(KEPT_UNTIL_SQL.to_string());
    }
    format!(
        "SELECT {} FROM {measured}{latest} GROUP BY {}",
        select_cols.join(", "),
        group_cols.join(", "),
    )
}

/// The aggregation a query names; one without a known name is averaged.
fn distribution_aggregation(agg_type: Option<&str>) -> AggregationType {
    let name = agg_type.unwrap_or_default().trim().to_ascii_lowercase();
    match name.as_str() {
        "sum" => AggregationType::Sum,
        "count" => AggregationType::Count,
        "min" | "minimum" | "minimum value" => AggregationType::Min,
        "max" | "maximum" | "maximum value" => AggregationType::Max,
        "p50" => AggregationType::P50,
        "p75" => AggregationType::P75,
        "p90" => AggregationType::P90,
        "p95" => AggregationType::P95,
        "p99" => AggregationType::P99,
        _ => AggregationType::Avg,
    }
}

/// The clause that leaves, of the rows that a read `from` a table takes, those that say what each
/// series said last in every time bucket.
pub(crate) fn latest_reading_clause(
    from: &str,
    group_by: &[String],
    bucket_secs: Option<i64>,
    now: DateTime<Utc>,
) -> String {
    let bucket = bucket_ms_sql(bucket_secs, now);
    let series: String = group_by
        .iter()
        .map(|attribute| format!(", {}", attribute_of_row("attributes", attribute)))
        .collect();
    format!(
        "({bucket}, time{series}) GLOBAL IN (\
            SELECT {bucket} AS readIn, max(time){series} FROM {from} GROUP BY readIn{series}\
        )"
    )
}

/// Where the rows of a metric are read.
///
/// What OneUptime measures of incidents, alerts and maintenance events is corrected and deleted
/// after it was written, so it has a table of its own. Of each point the newest version counts,
/// unless it is deleted, as in the explorer's chart (`MetricRollupRouter`).
pub(crate) fn table_of_metric(project_id: Uuid, metric_name: &str) -> Cow<'static, str> {
    if !is_mutable_metric_name(metric_name) {
        return Cow::Borrowed(METRIC_ROWS);
    }
    Cow::Owned(format!(
        "(SELECT * FROM (\
            SELECT projectId, name, primaryEntityId, \
                argMax(time, version) AS time, argMax(attributes, version) AS attributes, \
                argMax(value, version) AS value, argMax(retentionDate, version) AS retentionDate, \
                argMax(isDeleted, version) AS isDeleted \
            FROM MutableMetricItem WHERE projectId = {} AND name = {} \
            GROUP BY projectId, name, primaryEntityType, primaryEntityId, metricPointId\
        ) WHERE isDeleted = false AND retentionDate >= now())",
        ch_quote(&project_id.to_string()),
        ch_quote(metric_name),
    ))
}

/// The statement of a table without the columns of histograms: that of [`table_of_metric`] for
/// what OneUptime measures itself, and the small ones of tests.
pub fn build_scalar_metric_sql(
    table: &str,
    where_clauses: &[String],
    agg_type: Option<&str>,
    group_by: &[String],
    bucket_secs: Option<i64>,
    now: DateTime<Utc>,
) -> String {
    let data_points = scalar_metric_select(
        table,
        where_clauses,
        agg_type,
        group_by,
        bucket_secs,
        now,
        false,
    );
    format!("{data_points} ORDER BY bucketMs DESC LIMIT {MAX_METRIC_QUERY_ROWS}")
}

/// The data points [`build_scalar_metric_sql`] reads, as [`distribution_metric_select`] has them.
pub(crate) fn scalar_metric_select(
    table: &str,
    where_clauses: &[String],
    agg_type: Option<&str>,
    group_by: &[String],
    bucket_secs: Option<i64>,
    now: DateTime<Utc>,
    reads_kept_until: bool,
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
    all_where.push(SCALAR_ROW_HAS_VALUE_SQL.to_string());
    let bucket_expr = bucket_ms_sql(bucket_secs, now);
    let mut select_cols = vec![
        format!("{bucket_expr} AS bucketMs"),
        format!("{agg_expr} AS aggVal"),
    ];
    let mut group_cols = vec!["bucketMs".to_string()];
    for (idx, attr_key) in group_by.iter().enumerate() {
        let alias = format!("g_{idx}");
        let value = attribute_of_row("attributes", attr_key);
        select_cols.push(format!("{value} AS {alias}"));
        group_cols.push(alias);
    }
    if reads_kept_until {
        select_cols.push(KEPT_UNTIL_SQL.to_string());
    }
    format!(
        "SELECT {} FROM {table} WHERE {} GROUP BY {}",
        select_cols.join(", "),
        all_where.join(" AND "),
        group_cols.join(", "),
    )
}

const OF_SERVICES: &str = "primaryEntityId IN (";

/// The clause of a read of the rows of these services.
pub(crate) fn of_services(service_ids: &[String]) -> String {
    format!("{OF_SERVICES}{})", ch_in_list(service_ids))
}

/// Whether a clause is one of [`of_services`]: the hourly and minutely rollups know whose rows
/// they count, and nothing else of them.
pub(crate) fn names_services(clause: &str) -> bool {
    clause.starts_with(OF_SERVICES)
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
