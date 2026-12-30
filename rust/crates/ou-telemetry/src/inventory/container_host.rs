//! What runs on a Docker or a Podman host (`DockerResource` / `PodmanResource`), as
//! Node's ingest wrote it: from the host's inventory snapshot logs
//! (`DockerInventoryExtractor` / `PodmanInventoryExtractor` into
//! `DockerResourceService.bulkUpsert`), and from the docker_stats readings of its
//! containers (`bufferDockerSnapshotMetric` into `bulkUpsertContainers`). The two
//! runtimes' code was the same but for its tables and names.

use super::js::{js_date, js_number_to_string, parse_js_date};
use super::snapshot_throttle::{compute_fingerprint, FingerprintPart, SnapshotThrottle};
use super::{
    clamp_text, is_transient_pg_error, long_text, short_text, storable_json_string,
    UPSERT_BATCH_SIZE,
};
use crate::container_stats_percent_unit::stored_unit;
use crate::otlp_codec::{AnyValue, KeyValue, NumberDataPoint, OtlpMetricData, ResourceMetrics};
use crate::pipelines::trim_js;
use crate::unpacked::json_in_a_record;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::BTreeMap;
use uuid::Uuid;

/// A container runtime's inventory tables and names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainerRuntime {
    /// The runtime's name, for what is logged.
    pub label: &'static str,
    /// The inventory table.
    pub resource_table: &'static str,
    /// The inventory's column naming its host.
    pub host_column: &'static str,
    /// The log record attribute naming a snapshot record's kind.
    pub kind_attribute: &'static str,
    /// The snapshot throttle's namespace of the container readings.
    pub throttle_namespace: &'static str,
}

/// Docker's tables (`DockerResource`, `oneuptime.docker.kind`).
pub const DOCKER: ContainerRuntime = ContainerRuntime {
    label: "Docker",
    resource_table: "DockerResource",
    host_column: "dockerHostId",
    kind_attribute: "oneuptime.docker.kind",
    throttle_namespace: "docker-container",
};

/// Podman's tables (`PodmanResource`, `oneuptime.podman.kind`).
pub const PODMAN: ContainerRuntime = ContainerRuntime {
    label: "Podman",
    resource_table: "PodmanResource",
    host_column: "podmanHostId",
    kind_attribute: "oneuptime.podman.kind",
    throttle_namespace: "podman-container",
};

/// The docker_stats readings a container's row mirrors (`DOCKER_SNAPSHOT_METRIC_NAMES`).
pub const CONTAINER_SNAPSHOT_METRIC_NAMES: [&str; 3] = [
    CPU_UTILIZATION_METRIC,
    MEMORY_USAGE_TOTAL_METRIC,
    UPTIME_METRIC,
];

const CPU_UTILIZATION_METRIC: &str = "container.cpu.utilization";
const MEMORY_USAGE_TOTAL_METRIC: &str = "container.memory.usage.total";
const UPTIME_METRIC: &str = "container.uptime";

/// `CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX`: how the agents' collectors name a
/// container label they copy onto its readings.
const CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX: &str = "container.label.";

/// `CONTAINER_CLASSIFIER_LABEL_KEYS`: the labels a container's row keeps from its
/// readings, and no other attribute.
const CONTAINER_CLASSIFIER_LABEL_KEYS: [&str; 9] = [
    "com.docker.compose.oneoff",
    "com.docker.compose.project",
    "com.docker.compose.service",
    "com.docker.swarm.service.name",
    "io.kubernetes.pod.name",
    "io.podman.compose.project",
    "io.podman.compose.service",
    "org.testcontainers",
    "org.testcontainers.sessionId",
];

/// One object of a host's inventory snapshot (`ParsedDockerResource`).
#[derive(Debug, Clone, PartialEq)]
pub struct HostResource {
    /// `Container`, `Image`, `Network` or `Volume`.
    pub kind: &'static str,
    /// The container's, image's, network's or volume's name.
    pub name: String,
    /// The short id (a container's, image's or network's).
    pub container_id: Option<String>,
    /// A container's image.
    pub image_name: Option<String>,
    /// A container's state, or a network's or volume's `driver/scope`.
    pub state: Option<String>,
    /// Its labels.
    pub labels: Option<Map<String, Value>>,
    /// When it was created.
    pub created_at: Option<DateTime<Utc>>,
    /// When the snapshot saw it.
    pub last_seen_at: DateTime<Utc>,
}

/// `isInventoriedDockerKind`: the kinds a snapshot record is read for (only their
/// singular names, as Node's gate took them).
pub fn is_inventoried_kind(kind: &str) -> bool {
    matches!(
        kind.to_lowercase().as_str(),
        "container" | "image" | "network" | "volume"
    )
}

/// `canonicalDockerKind`.
fn canonical_kind(kind: &str) -> Option<&'static str> {
    match trim_js(kind).to_lowercase().as_str() {
        "container" | "containers" => Some("Container"),
        "image" | "images" => Some("Image"),
        "network" | "networks" => Some("Network"),
        "volume" | "volumes" => Some("Volume"),
        _ => None,
    }
}

/// `extractDockerInventoryResource`: the object a snapshot record's body describes
/// (its JSON, or the JSON's `data`), or `None` when it names none.
pub fn extract_host_resource(
    kind: &str,
    body: &str,
    last_seen_at: DateTime<Utc>,
) -> Option<HostResource> {
    let canonical = canonical_kind(kind)?;
    let Some(Value::Object(body)) = json_in_a_record(body) else {
        return None;
    };
    let data = match body.get("data") {
        Some(Value::Object(inner)) => inner,
        _ => &body,
    };
    let last_seen_at = js_date(last_seen_at);
    match canonical {
        "Container" => parse_container(data, last_seen_at),
        "Image" => parse_image(data, last_seen_at),
        "Network" => parse_network(data, last_seen_at),
        _ => parse_volume(data, last_seen_at),
    }
}

/// `readString`: a string that is not white space alone, trimmed.
fn read_string(data: &Map<String, Value>, key: &str) -> Option<String> {
    match data.get(key) {
        Some(Value::String(text)) if !trim_js(text).is_empty() => Some(trim_js(text).to_string()),
        _ => None,
    }
}

fn read_object(data: &Map<String, Value>, key: &str) -> Option<Map<String, Value>> {
    match data.get(key) {
        Some(Value::Object(object)) => Some(object.clone()),
        _ => None,
    }
}

fn read_created(data: &Map<String, Value>) -> Option<DateTime<Utc>> {
    read_string(data, "CreatedAt").and_then(|text| parse_js_date(&text))
}

/// A network's or volume's `driver/scope`, `None` when it has neither.
fn driver_scope(data: &Map<String, Value>) -> Option<String> {
    let parts: Vec<String> = [read_string(data, "Driver"), read_string(data, "Scope")]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn parse_container(data: &Map<String, Value>, last_seen_at: DateTime<Utc>) -> Option<HostResource> {
    let names = read_string(data, "Names")
        .or_else(|| read_string(data, "Name"))
        .unwrap_or_default();
    let name = names
        .split(',')
        .map(|name| {
            let name = trim_js(name);
            name.strip_prefix('/').unwrap_or(name)
        })
        .find(|name| !name.is_empty())?
        .to_string();
    Some(HostResource {
        kind: "Container",
        name,
        container_id: read_string(data, "Id").map(|id| clamp_text(&id, 12)),
        image_name: read_string(data, "Image"),
        state: read_string(data, "State").map(|state| state.to_lowercase()),
        labels: read_object(data, "Labels"),
        created_at: read_created(data),
        last_seen_at,
    })
}

fn parse_image(data: &Map<String, Value>, last_seen_at: DateTime<Utc>) -> Option<HostResource> {
    let tag = read_string(data, "Tag");
    let name = read_string(data, "Name").or_else(|| {
        read_string(data, "Repository")
            .filter(|repository| repository != "<none>")
            .map(|repository| match tag.as_deref() {
                Some(tag) if tag != "<none>" => format!("{repository}:{tag}"),
                _ => repository,
            })
    })?;
    let id = read_string(data, "ID").or_else(|| read_string(data, "Id"));
    Some(HostResource {
        kind: "Image",
        name,
        container_id: id.map(|id| clamp_text(id.strip_prefix("sha256:").unwrap_or(&id), 12)),
        image_name: None,
        state: None,
        labels: read_object(data, "Labels"),
        created_at: read_created(data),
        last_seen_at,
    })
}

fn parse_network(data: &Map<String, Value>, last_seen_at: DateTime<Utc>) -> Option<HostResource> {
    let name = read_string(data, "Name")?;
    let id = read_string(data, "ID").or_else(|| read_string(data, "Id"));
    Some(HostResource {
        kind: "Network",
        name,
        container_id: id.map(|id| clamp_text(&id, 12)),
        image_name: None,
        state: driver_scope(data),
        labels: read_object(data, "Labels"),
        created_at: read_created(data),
        last_seen_at,
    })
}

fn parse_volume(data: &Map<String, Value>, last_seen_at: DateTime<Utc>) -> Option<HostResource> {
    let name = read_string(data, "Name")?;
    Some(HostResource {
        kind: "Volume",
        name,
        container_id: None,
        image_name: None,
        state: driver_scope(data),
        labels: read_object(data, "Labels"),
        created_at: read_created(data),
        last_seen_at,
    })
}

/// A container's latest readings in one request (`DockerContainerMetricBufferEntry`).
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerReading {
    /// The container's name: its row.
    pub container_name: String,
    /// Its id.
    pub container_id: Option<String>,
    /// Its image.
    pub image_name: Option<String>,
    /// Its latest CPU, in percent.
    pub cpu_percent: Option<f64>,
    /// Its latest memory, in bytes.
    pub memory_bytes: Option<f64>,
    /// The time of its latest reading.
    pub observed_at: DateTime<Utc>,
    /// The classifier labels its readings carry.
    pub labels: Option<Map<String, Value>>,
    /// When its current run started.
    pub started_at: Option<DateTime<Utc>>,
}

/// A resource attribute's text as Node's `readSnapshotAttr` read it: the last
/// attribute of the name, when it is text that is not empty.
pub(crate) fn resource_text<'a>(attributes: &'a [KeyValue], key: &str) -> Option<&'a str> {
    match attributes
        .iter()
        .rev()
        .find(|kv| kv.key == key)
        .map(|kv| &kv.value)
    {
        Some(AnyValue::String(text)) if !text.is_empty() => Some(text),
        _ => None,
    }
}

/// `readContainerSnapshotLabels`.
fn read_labels(attributes: &[KeyValue]) -> Option<Map<String, Value>> {
    let mut labels: Option<Map<String, Value>> = None;
    for key in CONTAINER_CLASSIFIER_LABEL_KEYS {
        let value = resource_text(
            attributes,
            &format!("{CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX}{key}"),
        )
        .or_else(|| resource_text(attributes, key));
        if let Some(value) = value {
            labels
                .get_or_insert_with(Map::new)
                .insert(key.to_string(), Value::String(value.to_string()));
        }
    }
    labels
}

/// `cpuValueToPercent`: a percent as it was sent when its unit says so, else a ratio.
pub(crate) fn cpu_value_to_percent(value: f64, unit: Option<&str>) -> f64 {
    if trim_js(unit.unwrap_or_default()) == "%" {
        value
    } else {
        value * 100.0
    }
}

/// `containerStartedAtFromUptime`: when the run a `container.uptime` reading counts
/// started.
fn started_at_from_uptime(
    value: f64,
    unit: Option<&str>,
    observed_at: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let unit = trim_js(unit.filter(|unit| !unit.is_empty()).unwrap_or("s"));
    let scale_ms = match unit {
        "ms" => 1.0,
        "min" => 60_000.0,
        _ => 1000.0,
    };
    let uptime_ms = value * scale_ms;
    if !uptime_ms.is_finite() || uptime_ms < 0.0 {
        return None;
    }
    let started_ms = (observed_at.timestamp_millis() as f64 - uptime_ms).round();
    DateTime::<Utc>::from_timestamp_millis(started_ms as i64)
}

/// A reading's value (`asDouble ?? asInt`), when it is a number.
pub(crate) fn point_value(point: &NumberDataPoint) -> Option<f64> {
    point
        .value
        .map(|value| value.as_f64())
        .filter(|value| value.is_finite())
}

/// A reading's time as a `Date` (`safeParseUnixNano`); a reading without one is
/// dated when it arrived.
pub(crate) fn point_time(point: &NumberDataPoint, received_at: DateTime<Utc>) -> DateTime<Utc> {
    if point.time_unix_nano == 0 {
        return js_date(received_at);
    }
    i64::try_from(point.time_unix_nano)
        .map(|nanos| js_date(DateTime::<Utc>::from_timestamp_nanos(nanos)))
        .unwrap_or_else(|_| js_date(received_at))
}

/// Each number reading of `resource_metrics` whose (lower-cased) name is in `names`:
/// its name, its stored unit, and the point.
pub(crate) fn number_points<'a>(
    resource_metrics: &'a ResourceMetrics,
    names: &'a [&'a str],
) -> impl Iterator<Item = (String, Option<String>, &'a NumberDataPoint)> + 'a {
    resource_metrics
        .scope_metrics
        .iter()
        .flat_map(move |scope_metrics| {
            let scope_name = scope_metrics
                .scope
                .as_ref()
                .map(|scope| scope.name.as_str());
            scope_metrics.metrics.iter().flat_map(move |metric| {
                let name = metric.name.to_lowercase();
                let points: &[NumberDataPoint] = if names.contains(&name.as_str()) {
                    match &metric.data {
                        OtlpMetricData::Gauge(points) => points,
                        OtlpMetricData::Sum { data_points, .. } => data_points,
                        _ => &[],
                    }
                } else {
                    &[]
                };
                let unit =
                    stored_unit(scope_name, &name, Some(metric.unit.as_str())).map(str::to_string);
                points
                    .iter()
                    .map(move |point| (name.clone(), unit.clone(), point))
            })
        })
}

/// `bufferDockerSnapshotMetric` for every container reading of one resource, folded
/// into its host's readings.
pub fn observe_container_metrics(
    readings: &mut BTreeMap<String, ContainerReading>,
    resource_metrics: &ResourceMetrics,
    received_at: DateTime<Utc>,
) {
    let attributes: &[KeyValue] = resource_metrics
        .resource
        .as_ref()
        .map(|resource| resource.attributes.as_slice())
        .unwrap_or_default();
    let Some(container_name) = resource_text(attributes, "container.name") else {
        return;
    };
    for (name, unit, point) in number_points(resource_metrics, &CONTAINER_SNAPSHOT_METRIC_NAMES) {
        let Some(value) = point_value(point) else {
            continue;
        };
        let observed_at = point_time(point, received_at);
        let reading = ContainerReading {
            container_name: container_name.to_string(),
            container_id: resource_text(attributes, "container.id").map(str::to_string),
            image_name: resource_text(attributes, "container.image.name").map(str::to_string),
            cpu_percent: (name == CPU_UTILIZATION_METRIC)
                .then(|| cpu_value_to_percent(value, unit.as_deref())),
            memory_bytes: (name == MEMORY_USAGE_TOTAL_METRIC).then(|| value.trunc().max(0.0)),
            observed_at,
            labels: read_labels(attributes),
            started_at: if name == UPTIME_METRIC {
                started_at_from_uptime(value, unit.as_deref(), observed_at)
            } else {
                None
            },
        };
        fold_container_reading(readings, reading);
    }
}

/// `foldDockerContainerSnapshot`: a newer-or-as-new reading replaces the one it
/// reads; the newest start wins; labels add up; id and image keep the first given.
fn fold_container_reading(
    readings: &mut BTreeMap<String, ContainerReading>,
    reading: ContainerReading,
) {
    let Some(existing) = readings.get_mut(&reading.container_name) else {
        readings.insert(reading.container_name.clone(), reading);
        return;
    };
    let newer = reading.observed_at >= existing.observed_at;
    if reading.cpu_percent.is_some() && newer {
        existing.cpu_percent = reading.cpu_percent;
    }
    if reading.memory_bytes.is_some() && newer {
        existing.memory_bytes = reading.memory_bytes;
    }
    if let Some(started_at) = reading.started_at {
        if existing
            .started_at
            .is_none_or(|existing| started_at > existing)
        {
            existing.started_at = Some(started_at);
        }
    }
    if let Some(labels) = reading.labels {
        existing.labels.get_or_insert_with(Map::new).extend(labels);
    }
    if reading.observed_at > existing.observed_at {
        existing.observed_at = reading.observed_at;
    }
    if existing.container_id.is_none() {
        existing.container_id = reading.container_id;
    }
    if existing.image_name.is_none() {
        existing.image_name = reading.image_name;
    }
}

/// What a request says of one runtime's hosts, by host row id.
#[derive(Debug, Default)]
pub struct ContainerHostInventory {
    /// Snapshot objects, in the order they came.
    pub resources: BTreeMap<String, Vec<HostResource>>,
    /// Container readings, by container name.
    pub readings: BTreeMap<String, BTreeMap<String, ContainerReading>>,
}

impl ContainerHostInventory {
    /// Whether it holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.resources.values().all(Vec::is_empty) && self.readings.values().all(BTreeMap::is_empty)
    }

    /// Writes the snapshot objects. Never fails: a failure is logged.
    pub async fn flush_resources(self, pool: &PgPool, project_id: &str, runtime: ContainerRuntime) {
        for (host_id, resources) in self.resources {
            if resources.is_empty() {
                continue;
            }
            if let Err(err) =
                upsert_host_resources(pool, project_id, runtime, &host_id, resources).await
            {
                tracing::error!(
                    host_id,
                    error = %err,
                    "Error upserting {}Resource inventory for host {host_id}",
                    runtime.label
                );
            }
        }
    }

    /// Writes the containers' readings, at most once a window for a container whose
    /// id, image, labels and start did not change. Never fails: a failure is logged.
    pub async fn flush_readings(self, pool: &PgPool, project_id: &str, runtime: ContainerRuntime) {
        let throttle = SnapshotThrottle::global();
        for (host_id, readings) in self.readings {
            if readings.is_empty() {
                continue;
            }
            let selection = throttle
                .filter_due(
                    runtime.throttle_namespace,
                    readings.into_values().collect(),
                    |reading: &ContainerReading| format!("{host_id}:{}", reading.container_name),
                    |reading: &ContainerReading| {
                        let labels = reading.labels.clone().map(Value::Object);
                        compute_fingerprint(&[
                            reading.container_id.as_deref().into(),
                            reading.image_name.as_deref().into(),
                            FingerprintPart::from(labels.as_ref()),
                            reading.started_at.into(),
                        ])
                    },
                )
                .await;
            if selection.due.is_empty() {
                continue;
            }
            match upsert_containers(pool, project_id, runtime, &host_id, &selection.due).await {
                Ok(()) => selection.commit(),
                Err(err) => {
                    selection.release().await;
                    tracing::warn!(
                        host_id,
                        error = %err,
                        "{} snapshot writeback failed for host {host_id}",
                        runtime.label
                    );
                }
            }
        }
    }
}

/// Why an inventory write failed.
#[derive(Debug, thiserror::Error)]
pub enum InventoryWriteError {
    /// A row id that is not a UUID.
    #[error("{0} is not an id")]
    NotAnId(String),
    /// PostgreSQL refused the write.
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

pub(crate) fn parse_id(id: &str) -> Result<Uuid, InventoryWriteError> {
    Uuid::parse_str(id).map_err(|_| InventoryWriteError::NotAnId(id.to_string()))
}

/// `sanitizeResource`, and one row per object: a statement may not write a row
/// twice, so of one object sent twice the newest is kept.
fn sanitized_resources(resources: Vec<HostResource>) -> Vec<HostResource> {
    let mut rows: Vec<HostResource> = Vec::with_capacity(resources.len());
    let mut index_of: BTreeMap<(&'static str, String), usize> = BTreeMap::new();
    for resource in resources {
        let resource = HostResource {
            kind: resource.kind,
            name: long_text(&resource.name),
            container_id: resource.container_id.as_deref().map(short_text),
            image_name: resource.image_name.as_deref().map(long_text),
            state: resource.state.as_deref().map(short_text),
            ..resource
        };
        let key = (resource.kind, resource.name.clone());
        match index_of.get(&key) {
            Some(&index) => {
                if rows
                    .get(index)
                    .is_some_and(|kept| resource.last_seen_at >= kept.last_seen_at)
                {
                    rows[index] = resource;
                }
            }
            None => {
                index_of.insert(key, rows.len());
                rows.push(resource);
            }
        }
    }
    rows
}

/// `DockerResourceService.bulkUpsert`: each object's row, its identity kept where the
/// snapshot leaves it out, never written over by an older snapshot.
pub async fn upsert_host_resources(
    pool: &PgPool,
    project_id: &str,
    runtime: ContainerRuntime,
    host_id: &str,
    resources: Vec<HostResource>,
) -> Result<(), InventoryWriteError> {
    let project = parse_id(project_id)?;
    let host = parse_id(host_id)?;
    let table = runtime.resource_table;
    let rows = sanitized_resources(resources);
    for chunk in rows.chunks(UPSERT_BATCH_SIZE) {
        match upsert_host_resource_chunk(pool, project, runtime, host, chunk).await {
            Ok(()) => {}
            Err(err) if chunk.len() <= 1 || is_transient_pg_error(&err) => return Err(err.into()),
            Err(batch_err) => {
                tracing::warn!(
                    project_id,
                    host_id,
                    table,
                    rows = chunk.len(),
                    error = %batch_err,
                    "Container host resource batch upsert failed; retrying objects individually"
                );
                for resource in chunk {
                    if let Err(err) = upsert_host_resource_chunk(
                        pool,
                        project,
                        runtime,
                        host,
                        std::slice::from_ref(resource),
                    )
                    .await
                    {
                        if is_transient_pg_error(&err) {
                            return Err(err.into());
                        }
                        tracing::error!(
                            project_id,
                            host_id,
                            table,
                            kind = resource.kind,
                            name = %resource.name,
                            error = %err,
                            "Skipping container host resource row that PostgreSQL refused"
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

async fn upsert_host_resource_chunk(
    pool: &PgPool,
    project: Uuid,
    runtime: ContainerRuntime,
    host: Uuid,
    chunk: &[HostResource],
) -> Result<(), sqlx::Error> {
    let table = runtime.resource_table;
    let mut query = QueryBuilder::<Postgres>::new(format!(
        r#"INSERT INTO "{table}" ("projectId", "{host_column}", "kind", "name", "containerId", "imageName", "state", "labels", "resourceCreationTimestamp", "lastSeenAt", "version", "createdByActorType") "#,
        host_column = runtime.host_column,
    ));
    query.push_values(chunk, |mut row, resource| {
        row.push_bind(project)
            .push_bind(host)
            .push_bind(resource.kind)
            .push_bind(&resource.name)
            .push_bind(resource.container_id.as_deref())
            .push_bind(resource.image_name.as_deref())
            .push_bind(resource.state.as_deref())
            .push_bind(
                resource
                    .labels
                    .as_ref()
                    .map(|labels| storable_json_string(&Value::Object(labels.clone()))),
            )
            .push_unseparated("::jsonb")
            .push_bind(resource.created_at)
            .push_bind(resource.last_seen_at)
            .push_bind(0_i32)
            .push("'System'");
    });
    query.push(format!(
        r#" ON CONFLICT ("projectId", "{host_column}", "kind", "name") DO UPDATE SET
          "containerId" = COALESCE(EXCLUDED."containerId", "{table}"."containerId"),
          "imageName" = COALESCE(EXCLUDED."imageName", "{table}"."imageName"),
          "state" = COALESCE(EXCLUDED."state", "{table}"."state"),
          "labels" = CASE
            WHEN EXCLUDED."labels" IS NULL OR EXCLUDED."labels" = "{table}"."labels"
              THEN "{table}"."labels"
            ELSE EXCLUDED."labels"
          END,
          "resourceCreationTimestamp" = COALESCE(EXCLUDED."resourceCreationTimestamp", "{table}"."resourceCreationTimestamp"),
          "lastSeenAt" = EXCLUDED."lastSeenAt",
          "updatedAt" = CASE WHEN {changed} THEN now() ELSE "{table}"."updatedAt" END
        WHERE EXCLUDED."lastSeenAt" >= "{table}"."lastSeenAt""#,
        host_column = runtime.host_column,
        changed = coalesced_columns_changed_sql(
            table,
            &[
                "containerId",
                "imageName",
                "state",
                "labels",
                "resourceCreationTimestamp"
            ],
        ),
    ));
    query.build().execute(pool).await?;
    Ok(())
}

/// `getCoalescedColumnsChangedSql`: whether the snapshot changed any column it gave.
pub(crate) fn coalesced_columns_changed_sql(table: &str, columns: &[&str]) -> String {
    columns
        .iter()
        .map(|column| {
            format!(
                r#"(EXCLUDED."{column}" IS NOT NULL AND EXCLUDED."{column}" IS DISTINCT FROM "{table}"."{column}")"#
            )
        })
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// `bulkUpsertContainers`: each running container's row with its latest readings,
/// never written over by an older reading.
pub async fn upsert_containers(
    pool: &PgPool,
    project_id: &str,
    runtime: ContainerRuntime,
    host_id: &str,
    readings: &[ContainerReading],
) -> Result<(), InventoryWriteError> {
    let project = parse_id(project_id)?;
    let host = parse_id(host_id)?;
    let table = runtime.resource_table;
    for chunk in readings.chunks(UPSERT_BATCH_SIZE) {
        match upsert_container_readings_chunk(pool, project, runtime, host, chunk).await {
            Ok(()) => {}
            Err(err) if chunk.len() <= 1 || is_transient_pg_error(&err) => return Err(err.into()),
            Err(batch_err) => {
                tracing::warn!(
                    project_id,
                    host_id,
                    table,
                    rows = chunk.len(),
                    error = %batch_err,
                    "Container readings batch upsert failed; retrying containers individually"
                );
                for reading in chunk {
                    if let Err(err) = upsert_container_readings_chunk(
                        pool,
                        project,
                        runtime,
                        host,
                        std::slice::from_ref(reading),
                    )
                    .await
                    {
                        if is_transient_pg_error(&err) {
                            return Err(err.into());
                        }
                        tracing::error!(
                            project_id,
                            host_id,
                            table,
                            container = %reading.container_name,
                            error = %err,
                            "Skipping container reading row that PostgreSQL refused"
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

async fn upsert_container_readings_chunk(
    pool: &PgPool,
    project: Uuid,
    runtime: ContainerRuntime,
    host: Uuid,
    chunk: &[ContainerReading],
) -> Result<(), sqlx::Error> {
    let table = runtime.resource_table;
    let mut query = QueryBuilder::<Postgres>::new(format!(
        r#"INSERT INTO "{table}" ("projectId", "{host_column}", "kind", "name", "containerId", "imageName", "state", "latestCpuPercent", "latestMemoryBytes", "metricsUpdatedAt", "lastSeenAt", "version", "labels", "resourceCreationTimestamp", "createdByActorType") "#,
        host_column = runtime.host_column,
    ));
    query.push_values(chunk, |mut row, reading| {
        let labels = reading
            .labels
            .as_ref()
            .filter(|labels| !labels.is_empty())
            .map(|labels| storable_json_string(&Value::Object(labels.clone())));
        row.push_bind(project)
            .push_bind(host)
            .push_bind("Container")
            .push_bind(long_text(&reading.container_name))
            .push_bind(reading.container_id.as_deref().map(short_text))
            .push_bind(reading.image_name.as_deref().map(long_text))
            .push_bind(short_text("running"))
            .push_bind(reading.cpu_percent.map(js_number_to_string))
            .push_unseparated("::numeric")
            .push_bind(reading.memory_bytes.map(|bytes| format!("{bytes:.0}")))
            .push_unseparated("::bigint")
            .push_bind(reading.observed_at)
            .push_bind(reading.observed_at)
            .push_bind(0_i32)
            .push_bind(labels)
            .push_unseparated("::jsonb")
            .push_bind(reading.started_at)
            .push("'System'");
    });
    query.push(format!(
        r#" ON CONFLICT ("projectId", "{host_column}", "kind", "name") DO UPDATE SET
          "containerId" = COALESCE(EXCLUDED."containerId", "{table}"."containerId"),
          "imageName" = COALESCE(EXCLUDED."imageName", "{table}"."imageName"),
          "state" = EXCLUDED."state",
          "latestCpuPercent" = COALESCE(EXCLUDED."latestCpuPercent", "{table}"."latestCpuPercent"),
          "latestMemoryBytes" = COALESCE(EXCLUDED."latestMemoryBytes", "{table}"."latestMemoryBytes"),
          "metricsUpdatedAt" = EXCLUDED."metricsUpdatedAt",
          "lastSeenAt" = EXCLUDED."lastSeenAt",
          "labels" = CASE
            WHEN EXCLUDED."labels" IS NULL THEN "{table}"."labels"
            WHEN lower(left(EXCLUDED."containerId", 12)) <> lower(left("{table}"."containerId", 12))
              THEN EXCLUDED."labels"
            WHEN jsonb_typeof("{table}"."labels") = 'object'
              AND "{table}"."labels" @> EXCLUDED."labels"
              THEN "{table}"."labels"
            WHEN jsonb_typeof("{table}"."labels") = 'object'
              THEN "{table}"."labels" || EXCLUDED."labels"
            ELSE EXCLUDED."labels"
          END,
          "resourceCreationTimestamp" = CASE
            WHEN EXCLUDED."resourceCreationTimestamp" IS NULL THEN "{table}"."resourceCreationTimestamp"
            WHEN "{table}"."resourceCreationTimestamp" IS NULL
              OR lower(left(EXCLUDED."containerId", 12)) <> lower(left("{table}"."containerId", 12))
              OR EXCLUDED."resourceCreationTimestamp" > "{table}"."resourceCreationTimestamp" + interval '1 minute'
              THEN EXCLUDED."resourceCreationTimestamp"
            ELSE "{table}"."resourceCreationTimestamp"
          END,
          "updatedAt" = now()
        WHERE EXCLUDED."lastSeenAt" >= "{table}"."lastSeenAt""#,
        host_column = runtime.host_column,
    ));
    query.build().execute(pool).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at() -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp_millis(1_790_298_620_523).unwrap_or_default()
    }

    #[test]
    fn gates_on_the_singular_kinds_as_node_did() {
        assert!(is_inventoried_kind("Container"));
        assert!(is_inventoried_kind("VOLUME"));
        assert!(!is_inventoried_kind("containers"));
        assert!(!is_inventoried_kind(" container"));
        assert!(!is_inventoried_kind("Service"));
    }

    #[test]
    fn reads_containers_images_networks_and_volumes_as_node_did() -> Result<(), String> {
        let container = extract_host_resource(
            "container",
            &json!({ "data": { "Names": " /web , /alias", "Id": "abcdef1234567890", "Image": "nginx:1.25",
                               "State": "Running", "Labels": { "a": "b" },
                               "CreatedAt": "2024-01-15 10:30:00 +0000 UTC" } })
            .to_string(),
            at(),
        );
        let container = container.ok_or("a container is read")?;
        assert_eq!(container.kind, "Container");
        assert_eq!(container.name, "web");
        assert_eq!(container.container_id.as_deref(), Some("abcdef123456"));
        assert_eq!(container.state.as_deref(), Some("running"));
        assert_eq!(container.labels, json!({ "a": "b" }).as_object().cloned());
        assert_eq!(
            container.created_at.map(|at| at.to_rfc3339()).as_deref(),
            Some("2024-01-15T10:30:00+00:00")
        );

        let image = extract_host_resource(
            "image",
            &json!({ "Repository": "redis", "Tag": "7", "ID": "sha256:0123456789abcdef" })
                .to_string(),
            at(),
        );
        assert_eq!(image.as_ref().map(|i| i.name.as_str()), Some("redis:7"));
        assert_eq!(
            image.and_then(|i| i.container_id).as_deref(),
            Some("0123456789ab")
        );
        let untagged = extract_host_resource(
            "image",
            &json!({ "Repository": "redis", "Tag": "<none>" }).to_string(),
            at(),
        );
        assert_eq!(untagged.map(|i| i.name), Some("redis".to_string()));
        assert!(extract_host_resource(
            "image",
            &json!({ "Repository": "<none>" }).to_string(),
            at()
        )
        .is_none());

        let network = extract_host_resource(
            "network",
            &json!({ "Name": "bridge", "ID": "0123456789abcdef", "Driver": "bridge", "Scope": "local" }).to_string(),
            at(),
        );
        assert_eq!(
            network.and_then(|n| n.state).as_deref(),
            Some("bridge/local")
        );
        let volume = extract_host_resource("volume", &json!({ "Name": "data" }).to_string(), at());
        assert_eq!(volume.as_ref().and_then(|v| v.state.clone()), None);
        assert_eq!(volume.and_then(|v| v.container_id), None);

        assert!(
            extract_host_resource("container", &json!({ "Names": " / " }).to_string(), at())
                .is_none()
        );
        assert!(extract_host_resource("container", "not json", at()).is_none());
        assert!(
            extract_host_resource("service", &json!({ "Name": "x" }).to_string(), at()).is_none()
        );
        Ok(())
    }

    #[test]
    fn folds_readings_as_node_did() -> Result<(), String> {
        let mut readings = BTreeMap::new();
        let reading = |cpu: Option<f64>, at_ms: i64, id: Option<&str>, started_ms: Option<i64>| {
            ContainerReading {
                container_name: "web".into(),
                container_id: id.map(str::to_string),
                image_name: None,
                cpu_percent: cpu,
                memory_bytes: None,
                observed_at: DateTime::<Utc>::from_timestamp_millis(at_ms).unwrap_or_default(),
                labels: None,
                started_at: started_ms.and_then(DateTime::<Utc>::from_timestamp_millis),
            }
        };
        fold_container_reading(&mut readings, reading(Some(1.0), 2_000, None, Some(100)));
        fold_container_reading(
            &mut readings,
            reading(Some(9.0), 1_000, Some("first"), Some(50)),
        );
        fold_container_reading(
            &mut readings,
            reading(None, 3_000, Some("second"), Some(200)),
        );
        let web = readings.get("web").ok_or("the readings fold into one")?;
        assert_eq!(
            web.cpu_percent,
            Some(1.0),
            "an older reading does not replace a newer one"
        );
        assert_eq!(web.container_id.as_deref(), Some("first"));
        assert_eq!(web.started_at.map(|at| at.timestamp_millis()), Some(200));
        assert_eq!(web.observed_at.timestamp_millis(), 3_000);
        assert_eq!(cpu_value_to_percent(0.5, Some("%")), 0.5);
        assert_eq!(cpu_value_to_percent(0.5, Some("1")), 50.0);
        assert_eq!(
            started_at_from_uptime(1.5, Some("s"), at()).map(|at| at.timestamp_millis()),
            Some(1_790_298_619_023)
        );
        assert_eq!(started_at_from_uptime(-1.0, None, at()), None);
        Ok(())
    }
}
