//! What reads an added cloud metric, said before it is removed (Node's
//! `Types/Cloud/CloudAddedMetricReaders.ts`,
//! `Server/Utils/CloudConnection/CloudAddedMetricReaders.ts`, and
//! `CloudResourceMetrics.readersOf`, issues `#9807`, `#10078`, `#10084`, `#10085`, `#10107`).
//!
//! Uses [`crate::metric_readers`] so monitors, dashboard widgets, Metric SLOs, and metric
//! recording rules (plus recording rules' downstream output chains) are named only when the
//! caller may open them and counted otherwise. For a type-wide addition, also computes `keepFor`
//! so the UI can offer keeping the metric for only the resources its readers actually read.

use crate::cloud_connections::{
    get_cloud_added_metric_stored_name, get_cloud_added_metrics_of_resource,
    read_cloud_added_metrics, CLOUD_MAX_ADDED_METRICS_PER_CONNECTION,
};
use crate::metric_readers::{
    find_metric_readers_pg, FindMetricReadersOptions, MetricNameReference, MetricOutputReaders,
    MetricReader, MetricReaderKind, MetricReaderWidget, MetricReaders,
};
use crate::shown_image_access::{enrich_props_for_project, extract_row_uuid, is_access_refusal};
use crate::DomainError;
use ou_config::js;
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// Exact message returned when the resource cannot be read in the project (`loadTarget`).
pub const CLOUD_RESOURCE_NOT_FOUND_MESSAGE: &str =
    "This cloud resource was not found in the project.";

/// Exact message returned when the resource has no matching cloud connection (`readersOf`).
pub const NO_CONNECTION_FOR_ADDED_METRICS_MESSAGE: &str =
    "No cloud connection reads this resource, so it has no added metrics.";

/// Exact message returned when the key does not match an added metric of the resource (`readersOf`).
pub const METRIC_NOT_ADDED_MESSAGE: &str =
    "This metric is not added to what this resource's cloud connection reads.";

/// Maximum sibling resources of a type loaded for a type-wide addition (`getResourcesOfType`).
const MAX_RESOURCES_OF_TYPE: i64 = 10_000;

/// Kind of record reading an added cloud metric (`CloudAddedMetricReaderKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CloudAddedMetricReaderKind {
    Monitor,
    Dashboard,
    Slo,
    RecordingRule,
}

impl CloudAddedMetricReaderKind {
    const fn order(self) -> u8 {
        match self {
            Self::Monitor => 0,
            Self::Dashboard => 1,
            Self::Slo => 2,
            Self::RecordingRule => 3,
        }
    }
}

const READER_KINDS: [(MetricReaderKind, CloudAddedMetricReaderKind); 4] = [
    (
        MetricReaderKind::Monitor,
        CloudAddedMetricReaderKind::Monitor,
    ),
    (
        MetricReaderKind::Dashboard,
        CloudAddedMetricReaderKind::Dashboard,
    ),
    (
        MetricReaderKind::ServiceLevelObjective,
        CloudAddedMetricReaderKind::Slo,
    ),
    (
        MetricReaderKind::MetricRecordingRule,
        CloudAddedMetricReaderKind::RecordingRule,
    ),
];

/// A saved record that reads an added cloud metric (`CloudAddedMetricReader`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudAddedMetricReader {
    pub kind: CloudAddedMetricReaderKind,
    pub id: String,
    pub name: String,
    pub widgets: Vec<MetricReaderWidget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_metric_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reads_every_resource: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_readers: Option<MetricOutputReaders>,
}

/// Why a type-wide addition cannot be narrowed to a subset of resources (`CloudAddedMetricKeepBlock`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CloudAddedMetricKeepBlock {
    EveryResource,
    Unchecked,
    ConnectionFull,
}

/// A resource that a type-wide addition can be kept for (`CloudAddedMetricKeepFor.resources[]`):
/// one that the asker may not open carries no name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudAddedMetricKeepForResource {
    pub id: String,
    pub name: String,
}

/// Which resources of a type its readers read, and why narrowing may be blocked (`CloudAddedMetricKeepFor`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudAddedMetricKeepFor {
    pub resources: Vec<CloudAddedMetricKeepForResource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<CloudAddedMetricKeepBlock>,
}

/// Full response payload for `POST /api/cloud-connection/resource-metrics/:cloudResourceId/readers`
/// (`CloudAddedMetricReaders`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudAddedMetricReaders {
    pub readers: Vec<CloudAddedMetricReader>,
    pub hidden: usize,
    pub unchecked_kinds: Vec<CloudAddedMetricReaderKind>,
    pub hidden_by_kind: BTreeMap<CloudAddedMetricReaderKind, usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_for: Option<CloudAddedMetricKeepFor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_output_readers: Option<MetricOutputReaders>,
}

/// One resource of a type read by a connection (`getResourcesOfType` row).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudTypeResource {
    pub id: String,
    pub name: String,
    pub identifier: String,
}

/// Sorts readers: monitors, dashboards, SLOs, recording rules, then case-insensitive name, then id
/// (`sortCloudAddedMetricReaders`).
pub fn sort_cloud_added_metric_readers(readers: &mut [CloudAddedMetricReader]) {
    readers.sort_by(|a, b| {
        a.kind
            .order()
            .cmp(&b.kind.order())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// The single cloud resource a query's attribute filter names, or `None` if it names none
/// (`getNamedCloudResource`): any non-string attribute value (operator, list, number) or empty
/// map returns `None`.
pub fn get_named_cloud_resource(
    metric_name: &str,
    attributes: Option<&Map<String, Value>>,
) -> Option<MonitoredResource> {
    let attrs = attributes?;
    if attrs.is_empty() {
        return None;
    }
    let mut text = BTreeMap::new();
    for (key, value) in attrs {
        let s = value.as_str()?;
        text.insert(key.clone(), s.to_string());
    }
    MonitoredResource::of(metric_name, &text)
}

/// Whether a metric reference reads the added metric of what removing it stops reading
/// (`readsCloudAddedMetric`).
pub fn reads_cloud_added_metric<F>(
    reference: &MetricNameReference,
    stored_name: &str,
    service_id: Option<&str>,
    reads_resource: F,
) -> bool
where
    F: Fn(&MonitoredResource) -> bool,
{
    if js::trim(&reference.metric_name).to_lowercase() != js::trim(stored_name).to_lowercase() {
        return false;
    }
    if let (Some(ref_services), Some(conn_service)) = (reference.service_ids.as_ref(), service_id) {
        let target = conn_service.to_lowercase();
        if !ref_services.iter().any(|id| id == &target) {
            return false;
        }
    }
    match get_named_cloud_resource(&reference.metric_name, reference.attributes.as_ref()) {
        Some(resource) => reads_resource(&resource),
        None => true,
    }
}

/// Which cloud resource identifiers a slice of references names (lowercase), and whether any
/// reference reads every resource (`getCloudResourcesRead`).
pub fn get_cloud_resources_read(references: &[MetricNameReference]) -> (HashSet<String>, bool) {
    let mut identifiers = HashSet::new();
    let mut is_every_resource = false;
    for reference in references {
        if let Some(resource) =
            get_named_cloud_resource(&reference.metric_name, reference.attributes.as_ref())
        {
            identifiers.insert(resource.identifier().to_lowercase());
        } else {
            is_every_resource = true;
        }
    }
    (identifiers, is_every_resource)
}

fn to_cloud_reader(
    kind: CloudAddedMetricReaderKind,
    reader: &MetricReader,
) -> CloudAddedMetricReader {
    let output_metric_name = reader
        .output_metric_name
        .as_ref()
        .filter(|name| !name.is_empty())
        .cloned();
    CloudAddedMetricReader {
        kind,
        id: reader.id.clone(),
        name: reader.name.clone(),
        widgets: reader.widgets.clone().unwrap_or_default(),
        output_metric_name,
        reads_every_resource: None,
        output_readers: reader.output_readers.clone(),
    }
}

/// Builds a [`CloudAddedMetricReaders`] answer from [`MetricReaders`] and optional type-wide
/// resources (`findCloudAddedMetricReaders` post-processing).
pub fn build_cloud_added_metric_readers(
    found: &MetricReaders,
    keep_for_resources: Option<&[CloudTypeResource]>,
) -> CloudAddedMetricReaders {
    let is_keep_for = keep_for_resources.is_some();
    let mut readers: Vec<CloudAddedMetricReader> = Vec::new();
    let mut unchecked_kinds: Vec<CloudAddedMetricReaderKind> = Vec::new();
    let mut hidden_by_kind: BTreeMap<CloudAddedMetricReaderKind, usize> = BTreeMap::new();
    let mut named: HashSet<String> = HashSet::new();
    let mut is_every_resource = false;
    let mut hidden = 0usize;

    let mut note = |references: &[MetricNameReference]| -> bool {
        let (identifiers, every) = get_cloud_resources_read(references);
        named.extend(identifiers);
        is_every_resource = is_every_resource || every;
        every
    };

    for (from, kind) in READER_KINDS {
        let of_kind = found.get(from);
        if !of_kind.is_checked {
            unchecked_kinds.push(kind);
        }
        hidden += of_kind.hidden_count;
        if of_kind.hidden_count > 0 {
            hidden_by_kind.insert(kind, of_kind.hidden_count);
        }
        for reader in &of_kind.readers {
            let mut cloud_reader = to_cloud_reader(kind, reader);
            if is_keep_for && note(reader.references.as_deref().unwrap_or(&[])) {
                cloud_reader.reads_every_resource = Some(true);
            }
            readers.push(cloud_reader);
        }
        if is_keep_for {
            note(of_kind.hidden_references.as_deref().unwrap_or(&[]));
        }
    }

    sort_cloud_added_metric_readers(&mut readers);

    let keep_for = keep_for_resources
        .filter(|_| !readers.is_empty() || hidden > 0)
        .map(|of_type| {
            let mut resources: Vec<CloudAddedMetricKeepForResource> = of_type
                .iter()
                .filter(|r| named.contains(&r.identifier.to_lowercase()))
                .map(|r| CloudAddedMetricKeepForResource {
                    id: r.id.clone(),
                    name: r.name.clone(),
                })
                .collect();
            resources.sort_by(|a, b| {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then_with(|| a.name.cmp(&b.name))
                    .then_with(|| a.id.cmp(&b.id))
            });
            let blocked_by = if !unchecked_kinds.is_empty() {
                Some(CloudAddedMetricKeepBlock::Unchecked)
            } else if is_every_resource {
                Some(CloudAddedMetricKeepBlock::EveryResource)
            } else {
                None
            };
            CloudAddedMetricKeepFor {
                resources,
                blocked_by,
            }
        });

    CloudAddedMetricReaders {
        readers,
        hidden,
        unchecked_kinds,
        hidden_by_kind,
        keep_for,
        hidden_output_readers: found.metric_recording_rule.hidden_output_readers.clone(),
    }
}

/// Applies the connection-cap block (`ConnectionFull`) to `keep_for` when replacing the type-wide
/// addition with per-resource additions would exceed `CLOUD_MAX_ADDED_METRICS_PER_CONNECTION`.
pub fn apply_connection_cap_block(
    readers: &mut CloudAddedMetricReaders,
    existing_added_count: usize,
) {
    if let Some(keep_for) = readers.keep_for.as_mut() {
        if keep_for.blocked_by.is_none()
            && existing_added_count.saturating_sub(1) + keep_for.resources.len()
                > CLOUD_MAX_ADDED_METRICS_PER_CONNECTION
        {
            keep_for.blocked_by = Some(CloudAddedMetricKeepBlock::ConnectionFull);
        }
    }
}

/// Leaves out the names of the resources that the asker may not open. They stay in the list, after
/// the others, so that the metric is kept for them too.
async fn name_the_resources_the_asker_reads(
    service: &PgService,
    keep_for: &mut CloudAddedMetricKeepFor,
    props: &InteractionProps,
) -> Result<(), DomainError> {
    let table = find_table("CloudResource")
        .ok_or_else(|| DomainError::Internal("Unknown table: CloudResource".to_string()))?;
    let ids: Vec<Uuid> = keep_for
        .resources
        .iter()
        .filter_map(|resource| Uuid::parse_str(&resource.id).ok())
        .collect();
    let readable = service.ids_read_among(table, &ids, props).await?;
    let readable: HashSet<String> = readable.iter().map(Uuid::to_string).collect();
    for resource in &mut keep_for.resources {
        if !readable.contains(&resource.id) {
            resource.name.clear();
        } else if resource.name.is_empty() {
            resource.name.clone_from(&resource.id);
        }
    }
    // Those without a name come by their ids: their order tells nothing of what they are called.
    keep_for
        .resources
        .sort_by_cached_key(|resource| resource.name.is_empty().then(|| resource.id.clone()));
    Ok(())
}

/// PostgreSQL implementation of `CloudResourceMetrics.readersOf`: loads the resource under caller
/// RBAC, verifies its connection and added metric, loads sibling resources for type-wide additions,
/// queries all four metric-reader tables scoped to the caller, and applies `keepFor` rules.
pub async fn readers_of_pg(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    cloud_resource_id: Uuid,
    key: &str,
    props: &InteractionProps,
) -> Result<CloudAddedMetricReaders, DomainError> {
    let project_str = project_id.to_string();
    let resource_str = cloud_resource_id.to_string();

    // Caller-scoped read of CloudResource (matches `CloudResourceMetrics.loadTarget`).
    let Some(table) = find_table("CloudResource") else {
        return Err(DomainError::BadData(
            CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string(),
        ));
    };
    let enriched = enrich_props_for_project(pool, props, &project_str).await?;
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(resource_str.clone()));
    query.insert("projectId".to_string(), Value::String(project_str.clone()));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("projectId".to_string(), Value::Bool(true));
    match service
        .find_by(table, query, Some(&select), None, 0, 1, &enriched, false)
        .await
    {
        Ok(res) => {
            if res
                .rows
                .first()
                .and_then(|row| extract_row_uuid(row.get("_id")))
                .is_none()
            {
                return Err(DomainError::BadData(
                    CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string(),
                ));
            }
        }
        Err(err) if is_access_refusal(&err) => {
            return Err(DomainError::from(err));
        }
        Err(err) => {
            return Err(DomainError::Internal(format!(
                "CloudResource caller-scoped read failed: {err}"
            )));
        }
    }

    // Load resource + its connection of the same project and provider (`loadTarget`).
    let row = sqlx::query(
        r#"SELECT r."_id",
                  COALESCE(r."cloudProvider", '')::text AS "cloudProvider",
                  COALESCE(r."cloudResourceType", '')::text AS "cloudResourceType",
                  COALESCE(r."resourceIdentifier", '')::text AS "resourceIdentifier",
                  c."_id" AS "connectionId",
                  COALESCE(c."provider", '')::text AS "connectionProvider",
                  c."serviceId" AS "connectionServiceId",
                  c."addedMetrics" AS "addedMetrics"
           FROM "CloudResource" r
           LEFT JOIN "CloudConnection" c
             ON c."_id" = r."cloudConnectionId"
            AND c."projectId" = r."projectId"
            AND c."deletedAt" IS NULL
           WHERE r."_id" = $1
             AND r."projectId" = $2
             AND r."deletedAt" IS NULL"#,
    )
    .bind(cloud_resource_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| DomainError::Internal(format!("loading cloud resource target: {err}")))?;

    let Some(row) = row else {
        return Err(DomainError::BadData(
            CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string(),
        ));
    };

    let resource_provider: String = row
        .try_get::<String, _>("cloudProvider")
        .map_err(|err| DomainError::Internal(format!("reading cloudProvider: {err}")))?
        .to_lowercase();
    let resource_type: String = row
        .try_get("cloudResourceType")
        .map_err(|err| DomainError::Internal(format!("reading cloudResourceType: {err}")))?;
    let resource_identifier: String = row
        .try_get("resourceIdentifier")
        .map_err(|err| DomainError::Internal(format!("reading resourceIdentifier: {err}")))?;
    let connection_id: Option<Uuid> = row
        .try_get("connectionId")
        .map_err(|err| DomainError::Internal(format!("reading connectionId: {err}")))?;
    let connection_provider: String = row
        .try_get("connectionProvider")
        .map_err(|err| DomainError::Internal(format!("reading connectionProvider: {err}")))?;
    let connection_service_id: Option<Uuid> = row
        .try_get("connectionServiceId")
        .map_err(|err| DomainError::Internal(format!("reading connectionServiceId: {err}")))?;
    let added_metrics_raw: Option<Value> = row
        .try_get("addedMetrics")
        .map_err(|err| DomainError::Internal(format!("reading addedMetrics: {err}")))?;

    // Match Node's `connection && String(connection.provider || "") === provider`.
    let Some(conn_id) = connection_id.filter(|_| connection_provider == resource_provider) else {
        return Err(DomainError::BadData(
            NO_CONNECTION_FOR_ADDED_METRICS_MESSAGE.to_string(),
        ));
    };

    let existing = read_cloud_added_metrics(added_metrics_raw.as_ref());
    let applying = get_cloud_added_metrics_of_resource(&existing, &resource_type, &resource_str);
    let Some(addition) = applying.into_iter().find(|metric| metric.key == key) else {
        return Err(DomainError::BadData(METRIC_NOT_ADDED_MESSAGE.to_string()));
    };

    let is_type_wide = addition.scope == "type";
    let of_type: Vec<CloudTypeResource> = if is_type_wide {
        let sib_rows = sqlx::query(
            r#"SELECT "_id",
                      COALESCE("name", '')::text AS "name",
                      COALESCE("resourceIdentifier", '')::text AS "resourceIdentifier"
               FROM "CloudResource"
               WHERE "projectId" = $1
                 AND "cloudConnectionId" = $2
                 AND "cloudResourceType" = $3
                 AND COALESCE("isArchived", FALSE) = FALSE
                 AND "deletedAt" IS NULL
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(conn_id)
        .bind(&resource_type)
        .bind(MAX_RESOURCES_OF_TYPE)
        .fetch_all(pool)
        .await
        .map_err(|err| DomainError::Internal(format!("loading sibling cloud resources: {err}")))?;

        let mut resources = Vec::with_capacity(sib_rows.len());
        for sib in sib_rows {
            let Ok(id) = sib.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let identifier: String = sib.try_get("resourceIdentifier").unwrap_or_default();
            if identifier.is_empty() {
                continue;
            }
            resources.push(CloudTypeResource {
                id: id.to_string(),
                name: sib.try_get("name").unwrap_or_default(),
                identifier: identifier.to_lowercase(),
            });
        }
        resources
    } else {
        Vec::new()
    };

    let identifiers: HashSet<String> = if is_type_wide {
        of_type.iter().map(|r| r.identifier.clone()).collect()
    } else {
        HashSet::from([resource_identifier.to_lowercase()])
    };

    let stored_name = get_cloud_added_metric_stored_name(&addition);
    let service_id_str = connection_service_id.map(|id| id.to_string());
    let found = find_metric_readers_pg(
        pool,
        service,
        project_id,
        props,
        FindMetricReadersOptions {
            keeps_references: is_type_wide,
            follows_output_metrics: true,
        },
        |reference| {
            reads_cloud_added_metric(
                reference,
                &stored_name,
                service_id_str.as_deref(),
                |monitored| identifiers.contains(&monitored.identifier().to_lowercase()),
            )
        },
    )
    .await;

    let mut answer =
        build_cloud_added_metric_readers(&found, is_type_wide.then_some(of_type.as_slice()));
    apply_connection_cap_block(&mut answer, existing.len());
    if let Some(keep_for) = &mut answer.keep_for {
        name_the_resources_the_asker_reads(service, keep_for, &enriched).await?;
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metric_readers::{
        find_metric_readers_in_records, CandidateReaderIds, DashboardSourceRecord,
        MonitorSourceRecord, ProjectMetricReaderRecords, RecordingRuleSourceRecord,
        SloSourceRecord, VisibleReaderIds, SLI_TYPE_METRIC,
    };
    use serde_json::json;

    const SERVICE: &str = "5f8b9c1e-5555-4555-8555-555555555555";
    const OTHER_SERVICE: &str = "5f8b9c1e-6666-4666-8666-666666666666";
    const ACCOUNT: &str = "123456789012";
    const SWAP: &str = "amazonaws.com/aws/rds/swapusage";
    const CPU: &str = "amazonaws.com/aws/rds/cpuutilization";

    fn db_attrs(name: &str) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("Namespace".to_string(), json!("AWS/RDS"));
        map.insert("Dimensions.DBInstanceIdentifier".to_string(), json!(name));
        map.insert("resource.cloud.account.id".to_string(), json!(ACCOUNT));
        map.insert("resource.cloud.region".to_string(), json!("us-east-1"));
        map
    }

    fn db_identifier(name: &str) -> String {
        get_named_cloud_resource(SWAP, Some(&db_attrs(name)))
            .map(|r| r.identifier().to_lowercase())
            .unwrap_or_default()
    }

    fn id(n: u32) -> String {
        format!("5f8b9c1e-9999-4999-8999-{n:012}")
    }

    fn query(metric_name: &str, attrs: Map<String, Value>, service_ids: Option<&[&str]>) -> Value {
        let mut filter = Map::new();
        filter.insert("metricName".to_string(), json!(metric_name));
        filter.insert("attributes".to_string(), Value::Object(attrs));
        if let Some(ids) = service_ids {
            filter.insert("telemetryServiceIds".to_string(), json!(ids));
        }
        json!({ "metricQueryData": { "filterData": filter } })
    }

    fn all_visible(candidates: &CandidateReaderIds) -> VisibleReaderIds {
        VisibleReaderIds {
            monitor: Some(
                candidates
                    .monitor
                    .iter()
                    .map(|s| s.to_lowercase())
                    .collect(),
            ),
            dashboard: Some(
                candidates
                    .dashboard
                    .iter()
                    .map(|s| s.to_lowercase())
                    .collect(),
            ),
            service_level_objective: Some(
                candidates
                    .service_level_objective
                    .iter()
                    .map(|s| s.to_lowercase())
                    .collect(),
            ),
            metric_recording_rule: Some(
                candidates
                    .metric_recording_rule
                    .iter()
                    .map(|s| s.to_lowercase())
                    .collect(),
            ),
        }
    }

    #[test]
    fn resolves_named_resource_and_matches_service_and_resource_scope() {
        let orders_id = db_identifier("orders");
        assert!(orders_id.starts_with("aws:"));

        let reads_orders = |r: &MonitoredResource| r.identifier().to_lowercase() == orders_id;

        // Case-insensitive + trimmed metric name.
        assert!(reads_cloud_added_metric(
            &MetricNameReference {
                metric_name: " AmazonAWS.com/AWS/RDS/SwapUsage ".to_string(),
                service_ids: None,
                attributes: Some(db_attrs("orders")),
            },
            SWAP,
            Some(SERVICE),
            reads_orders,
        ));
        // Wrong resource -> false.
        assert!(!reads_cloud_added_metric(
            &MetricNameReference {
                metric_name: SWAP.to_string(),
                service_ids: None,
                attributes: Some(db_attrs("billing")),
            },
            SWAP,
            Some(SERVICE),
            reads_orders,
        ));
        // Wrong service -> false; connection with no service -> true.
        assert!(!reads_cloud_added_metric(
            &MetricNameReference {
                metric_name: SWAP.to_string(),
                service_ids: Some(vec![OTHER_SERVICE.to_string()]),
                attributes: None,
            },
            SWAP,
            Some(SERVICE),
            reads_orders,
        ));
        assert!(reads_cloud_added_metric(
            &MetricNameReference {
                metric_name: SWAP.to_string(),
                service_ids: Some(vec![OTHER_SERVICE.to_string()]),
                attributes: None,
            },
            SWAP,
            None,
            reads_orders,
        ));
        // Operator attribute value names no single resource -> matches (safe side).
        let mut with_op = db_attrs("billing");
        with_op.insert(
            "Dimensions.DBInstanceIdentifier".to_string(),
            json!({ "_type": "Includes", "value": ["orders", "billing"] }),
        );
        assert!(get_named_cloud_resource(SWAP, Some(&with_op)).is_none());
        assert!(reads_cloud_added_metric(
            &MetricNameReference {
                metric_name: SWAP.to_string(),
                service_ids: None,
                attributes: Some(with_op),
            },
            SWAP,
            Some(SERVICE),
            reads_orders,
        ));
    }

    #[test]
    fn builds_sorted_readers_output_chains_hidden_counts_and_keep_for() {
        let orders_id = db_identifier("orders");
        let billing_id = db_identifier("billing");
        let reports_id = db_identifier("reports");
        let of_type = vec![
            CloudTypeResource {
                id: id(101),
                name: "orders".to_string(),
                identifier: orders_id.clone(),
            },
            CloudTypeResource {
                id: id(102),
                name: "billing".to_string(),
                identifier: billing_id.clone(),
            },
            CloudTypeResource {
                id: id(103),
                name: "reports".to_string(),
                identifier: reports_id.clone(),
            },
        ];
        let known: HashSet<String> = of_type.iter().map(|r| r.identifier.clone()).collect();

        let source = ProjectMetricReaderRecords {
            monitors: Some(vec![
                MonitorSourceRecord {
                    id: id(1),
                    name: "Orders swap".to_string(),
                    monitor_steps: Some(query(SWAP, db_attrs("orders"), Some(&[SERVICE]))),
                },
                MonitorSourceRecord {
                    id: id(2),
                    name: "Secret reports swap".to_string(),
                    monitor_steps: Some(query(SWAP, db_attrs("reports"), None)),
                },
                MonitorSourceRecord {
                    id: id(3),
                    name: "Downstream alert".to_string(),
                    monitor_steps: Some(query("secret_swap_rate", Map::new(), None)),
                },
            ]),
            dashboards: Some(vec![DashboardSourceRecord {
                id: id(4),
                name: "DB Board".to_string(),
                dashboard_view_config: Some(json!({
                    "_type": "DashboardViewConfig",
                    "components": [{
                        "componentId": { "_type": "ObjectID", "value": "chart-1" },
                        "componentType": "Chart",
                        "arguments": {
                            "chartTitle": "Swap",
                            "metricQueryConfigs": [query(SWAP, db_attrs("orders"), None)],
                        }
                    }]
                })),
            }]),
            slos: Some(vec![SloSourceRecord {
                id: id(5),
                name: "Orders SLO".to_string(),
                sli_type: SLI_TYPE_METRIC.to_string(),
                metric_query_config: Some(json!({
                    "metricName": CPU,
                })),
                service_ids: vec![SERVICE.to_string()],
            }]),
            recording_rules: Some(vec![RecordingRuleSourceRecord {
                id: id(6),
                name: "Secret swap rate".to_string(),
                output_metric_name: "secret_swap_rate".to_string(),
                definition: Some(json!({
                    "sources": [{
                        "alias": "A",
                        "metricName": SWAP,
                    }]
                })),
            }]),
        };

        // Caller can see monitor 1, monitor 3, dashboard 4; cannot see monitor 2 or rule 6.
        let found = find_metric_readers_in_records(
            &source,
            |reference| {
                reads_cloud_added_metric(reference, SWAP, Some(SERVICE), |m| {
                    known.contains(&m.identifier().to_lowercase())
                })
            },
            FindMetricReadersOptions {
                keeps_references: true,
                follows_output_metrics: true,
            },
            |_| VisibleReaderIds {
                monitor: Some(HashSet::from([id(1), id(3)])),
                dashboard: Some(HashSet::from([id(4)])),
                service_level_objective: Some(HashSet::new()),
                metric_recording_rule: Some(HashSet::new()),
            },
        );

        let mut answer = build_cloud_added_metric_readers(&found, Some(&of_type));
        assert_eq!(answer.readers.len(), 2);
        assert_eq!(answer.readers[0].kind, CloudAddedMetricReaderKind::Monitor);
        assert_eq!(answer.readers[0].name, "Orders swap");
        assert_eq!(
            answer.readers[1].kind,
            CloudAddedMetricReaderKind::Dashboard
        );
        assert_eq!(answer.readers[1].widgets.len(), 1);
        assert_eq!(answer.readers[1].widgets[0].id, "chart-1");

        // Hidden direct readers: monitor 2 + recording rule 6.
        assert_eq!(answer.hidden, 2);
        assert_eq!(
            answer
                .hidden_by_kind
                .get(&CloudAddedMetricReaderKind::Monitor),
            Some(&1)
        );
        assert_eq!(
            answer
                .hidden_by_kind
                .get(&CloudAddedMetricReaderKind::RecordingRule),
            Some(&1)
        );

        // Downstream monitor 3 appears under hiddenOutputReaders without leaking rule 6's name!
        let hidden_out = answer.hidden_output_readers.as_ref();
        assert_eq!(hidden_out.map(|o| o.monitors.readers.len()), Some(1));
        assert_eq!(
            hidden_out.and_then(|o| o.monitors.readers.first().map(|m| m.name.as_str())),
            Some("Downstream alert")
        );
        let serialized = serde_json::to_string(&answer).unwrap_or_default();
        assert!(!serialized.contains("Secret swap rate"));
        assert!(!serialized.contains("Secret reports swap"));

        // keepFor includes both orders (visible) and reports (hidden monitor), blocked by EveryResource (hidden rule 6).
        let kf = answer.keep_for.as_ref();
        assert_eq!(
            kf.map(|k| k
                .resources
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>()),
            Some(vec!["orders", "reports"])
        );
        assert_eq!(
            kf.and_then(|k| k.blocked_by),
            Some(CloudAddedMetricKeepBlock::EveryResource)
        );

        // ConnectionFull cap applies when otherwise unblocked.
        let simple_source = ProjectMetricReaderRecords {
            monitors: Some(vec![
                MonitorSourceRecord {
                    id: id(1),
                    name: "Orders swap".to_string(),
                    monitor_steps: Some(query(SWAP, db_attrs("orders"), Some(&[SERVICE]))),
                },
                MonitorSourceRecord {
                    id: id(2),
                    name: "Billing swap".to_string(),
                    monitor_steps: Some(query(SWAP, db_attrs("billing"), Some(&[SERVICE]))),
                },
            ]),
            dashboards: Some(Vec::new()),
            slos: Some(Vec::new()),
            recording_rules: Some(Vec::new()),
        };
        let simple_found = find_metric_readers_in_records(
            &simple_source,
            |reference| {
                reads_cloud_added_metric(reference, SWAP, Some(SERVICE), |m| {
                    known.contains(&m.identifier().to_lowercase())
                })
            },
            FindMetricReadersOptions {
                keeps_references: true,
                follows_output_metrics: true,
            },
            all_visible,
        );
        answer = build_cloud_added_metric_readers(&simple_found, Some(&of_type));
        assert_eq!(answer.keep_for.as_ref().and_then(|k| k.blocked_by), None);
        apply_connection_cap_block(&mut answer, CLOUD_MAX_ADDED_METRICS_PER_CONNECTION);
        assert_eq!(
            answer.keep_for.as_ref().and_then(|k| k.blocked_by),
            Some(CloudAddedMetricKeepBlock::ConnectionFull)
        );
    }
}
