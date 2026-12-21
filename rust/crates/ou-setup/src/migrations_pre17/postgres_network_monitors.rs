//! Rust ports of the 16 self-contained Wave 4 pre-`17.0.0` PostgreSQL data
//! migrations covering network devices/sites/endpoints, monitors, dashboards,
//! metric types, and measurement units:
//!
//! - `MoveNetworkDeviceMonitorCollectionToDevices`
//! - `BackfillNetworkSiteTypes`
//! - `BackfillNetworkDeviceRoles`
//! - `BackfillNetworkSiteTypeParents`
//! - `NormalizeNetworkDeviceMonitoringMethod`
//! - `RepairKubernetesDashboardClusterCpuTile`
//! - `RewriteMeasurementPointsInTheirUnit`
//! - `AddMissingIdsToMonitorSteps`
//! - `RecordContainerPercentMetricUnits`
//! - `FillSyntheticMonitorBrowsersAndScreenSizes`
//! - `BindInfrastructureMonitorSteps`
//! - `RestoreNamespaceMetricMonitorTotals`
//! - `ClearMonitorGroupOnMonitorStatusPageResources`
//! - `BackfillNetworkEndpointCoarseLastSeenAt`
//! - `BackfillMonitorFirstMeasuredAt`
//! - `BackfillMonitorFirstMeasuredAtForUptimeHistory`

use crate::error_text;
use crate::migrations_17x::postgres_simple::{
    insert_monitor_feed, is_minute_read_interval, stored_metric_monitors_mut,
};
use chrono::{DateTime, Utc};
use ou_db_pg::Slug;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

const PAGE_SIZE: i64 = 500;
const LARGE_PAGE_SIZE: i64 = 1000;
const SITE_PAGE_SIZE: i64 = 10_000;
const COARSE_LAST_SEEN_PAGE_ATTEMPTS: usize = 3;

// ============================================================================
// 1. MoveNetworkDeviceMonitorCollectionToDevices (#95)
// ============================================================================

#[derive(Debug, Clone, Default)]
struct DeviceCollectionAcc {
    walk_interfaces: bool,
    collect_endpoints: bool,
    oids: Vec<Value>,
    project_ids: HashSet<Uuid>,
}

fn normalize_snmp_oid_entry(entry: &Value) -> Option<(String, Value)> {
    let obj = entry.as_object()?;
    let oid = obj
        .get("oid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let mut cleaned = Map::new();
    cleaned.insert("oid".to_string(), Value::String(oid.clone()));
    if let Some(name) = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        cleaned.insert("name".to_string(), Value::String(name.to_string()));
    }
    if let Some(desc) = obj
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        cleaned.insert("description".to_string(), Value::String(desc.to_string()));
    }
    Some((oid, Value::Object(cleaned)))
}

fn extract_network_device_steps(monitor_steps: &Value) -> Vec<&Map<String, Value>> {
    let steps = monitor_steps
        .as_object()
        .and_then(|o| o.get("value").or(Some(monitor_steps)))
        .and_then(Value::as_object)
        .and_then(|v| v.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array);
    let Some(steps) = steps else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for step in steps {
        let Some(step_obj) = step
            .as_object()
            .and_then(|o| o.get("value").and_then(Value::as_object).or(Some(o)))
        else {
            continue;
        };
        if let Some(nd) = step_obj
            .get("networkDeviceMonitor")
            .and_then(Value::as_object)
        {
            out.push(nd);
        }
    }
    out
}

/// `MoveNetworkDeviceMonitorCollectionToDevices`.
pub async fn move_network_device_monitor_collection_to_devices(
    pool: &PgPool,
) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut by_device: HashMap<Uuid, DeviceCollectionAcc> = HashMap::new();
    let mut monitor_ids: Vec<Uuid> = Vec::new();

    loop {
        let rows = match after_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "projectId", "monitorSteps"
                   FROM "Monitor"
                   WHERE "monitorType" = 'Network Device'
                     AND "deletedAt" IS NULL
                     AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(LARGE_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "projectId", "monitorSteps"
                   FROM "Monitor"
                   WHERE "monitorType" = 'Network Device'
                     AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(LARGE_PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        let page_len = rows.len();
        let mut last_id = None;
        for row in rows {
            let monitor_id: Uuid = row.try_get("_id").map_err(error_text)?;
            last_id = Some(monitor_id);
            monitor_ids.push(monitor_id);
            let project_id: Option<Uuid> = row.try_get("projectId").map_err(error_text)?;
            let steps: Option<Value> = row.try_get("monitorSteps").map_err(error_text)?;
            let (Some(project_id), Some(steps)) = (project_id, steps) else {
                continue;
            };

            for nd in extract_network_device_steps(&steps) {
                let Some(device_id) = nd
                    .get("networkDeviceId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .and_then(|s| Uuid::parse_str(s).ok())
                else {
                    continue;
                };
                let acc = by_device.entry(device_id).or_default();
                acc.project_ids.insert(project_id);
                if nd.get("monitorInterfaces").and_then(Value::as_bool) != Some(false) {
                    acc.walk_interfaces = true;
                }
                if nd.get("collectEndpoints").and_then(Value::as_bool) == Some(true) {
                    acc.collect_endpoints = true;
                }
                if let Some(oids) = nd.get("oids").and_then(Value::as_array) {
                    for entry in oids {
                        if let Some((_, cleaned)) = normalize_snmp_oid_entry(entry) {
                            acc.oids.push(cleaned);
                        }
                    }
                }
            }
        }

        if (page_len as i64) < LARGE_PAGE_SIZE {
            break;
        }
        after_id = last_id;
    }

    let mut updated_devices: usize = 0;
    for (device_id, acc) in by_device {
        let device_row = match sqlx::query(
            r#"SELECT "projectId", "snmpOids"
               FROM "NetworkDevice"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(device_id)
        .fetch_optional(pool)
        .await
        {
            Ok(row) => row,
            Err(err) => {
                tracing::error!(
                    "MoveNetworkDeviceMonitorCollectionToDevices: failed reading device {device_id}: {err}"
                );
                continue;
            }
        };
        let Some(device_row) = device_row else {
            continue;
        };
        let project_id: Uuid = match device_row.try_get("projectId") {
            Ok(pid) => pid,
            Err(err) => {
                tracing::error!(
                    "MoveNetworkDeviceMonitorCollectionToDevices: failed decoding projectId for {device_id}: {err}"
                );
                continue;
            }
        };
        if !acc.project_ids.contains(&project_id) {
            continue;
        }
        let existing_oids: Option<Value> = device_row.try_get("snmpOids").ok().flatten();
        let mut merged: Vec<Value> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        if let Some(arr) = existing_oids.as_ref().and_then(Value::as_array) {
            for entry in arr {
                if let Some((oid, cleaned)) = normalize_snmp_oid_entry(entry) {
                    if seen.insert(oid) {
                        merged.push(cleaned);
                    }
                }
            }
        }
        for entry in acc.oids {
            if let Some((oid, cleaned)) = normalize_snmp_oid_entry(&entry) {
                if seen.insert(oid) {
                    merged.push(cleaned);
                }
            }
        }
        let merged_json = Value::Array(merged);
        match sqlx::query(
            r#"UPDATE "NetworkDevice"
               SET "walkInterfaces" = $2,
                   "collectEndpoints" = $3,
                   "snmpOids" = $4::jsonb,
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(device_id)
        .bind(acc.walk_interfaces)
        .bind(acc.collect_endpoints)
        .bind(&merged_json)
        .execute(pool)
        .await
        {
            Ok(_) => updated_devices += 1,
            Err(err) => {
                tracing::error!(
                    "MoveNetworkDeviceMonitorCollectionToDevices: failed updating device {device_id}: {err}"
                );
            }
        }
    }

    let mut soft_deleted_probes: u64 = 0;
    for monitor_id in monitor_ids {
        match sqlx::query(
            r#"UPDATE "MonitorProbe"
               SET "deletedAt" = now(),
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "monitorId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .execute(pool)
        .await
        {
            Ok(done) => soft_deleted_probes += done.rows_affected(),
            Err(err) => {
                tracing::error!(
                    "MoveNetworkDeviceMonitorCollectionToDevices: failed soft-deleting MonitorProbe for monitor {monitor_id}: {err}"
                );
            }
        }
    }

    tracing::info!(
        "MoveNetworkDeviceMonitorCollectionToDevices: updated {updated_devices} device(s), soft-deleted {soft_deleted_probes} MonitorProbe row(s)."
    );
    Ok(())
}

// ============================================================================
// 2 & 4. BackfillNetworkSiteTypes (#96) & BackfillNetworkSiteTypeParents (#105)
// ============================================================================

struct DefaultSiteTypeSpec {
    name: &'static str,
    description: &'static str,
    is_unit_level: bool,
    order: i32,
    default_parent: Option<&'static str>,
}

const DEFAULT_NETWORK_SITE_TYPES: &[DefaultSiteTypeSpec] = &[
    DefaultSiteTypeSpec {
        name: "Account Type",
        description: "Top level grouping - the kind of account the sites underneath it belong to.",
        is_unit_level: false,
        order: 1,
        default_parent: None,
    },
    DefaultSiteTypeSpec {
        name: "Region",
        description: "A broad geographic region that groups markets and the sites within them.",
        is_unit_level: false,
        order: 2,
        default_parent: Some("Account Type"),
    },
    DefaultSiteTypeSpec {
        name: "Franchisee",
        description: "An operator or franchise partner responsible for a group of sites.",
        is_unit_level: false,
        order: 3,
        default_parent: Some("Region"),
    },
    DefaultSiteTypeSpec {
        name: "Market",
        description: "A metro or trade area that groups the sites within it.",
        is_unit_level: false,
        order: 4,
        default_parent: Some("Franchisee"),
    },
    DefaultSiteTypeSpec {
        name: "Unit",
        description:
            "An individual location with network devices. This is the leaf level of the hierarchy.",
        is_unit_level: true,
        order: 5,
        default_parent: Some("Market"),
    },
    DefaultSiteTypeSpec {
        name: "Data Center",
        description: "A data center or core facility that hosts shared infrastructure.",
        is_unit_level: false,
        order: 6,
        default_parent: None,
    },
    DefaultSiteTypeSpec {
        name: "Other",
        description: "Any site that does not fit the other levels.",
        is_unit_level: false,
        order: 7,
        default_parent: None,
    },
];

async fn fetch_active_project_ids(pool: &PgPool) -> Result<Vec<Uuid>, String> {
    let mut after_id: Option<Uuid> = None;
    let mut projects = Vec::new();
    loop {
        let page: Vec<Uuid> = match after_id {
            Some(cursor) => sqlx::query_scalar(
                r#"SELECT "_id" FROM "Project"
                   WHERE "deletedAt" IS NULL AND "_id" > $2
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(LARGE_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query_scalar(
                r#"SELECT "_id" FROM "Project"
                   WHERE "deletedAt" IS NULL
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(LARGE_PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };
        let len = page.len();
        let last = page.last().copied();
        projects.extend(page);
        if (len as i64) < LARGE_PAGE_SIZE {
            break;
        }
        after_id = last;
    }
    Ok(projects)
}

async fn backfill_site_types_for_project(
    pool: &PgPool,
    project_id: Uuid,
    seed_defaults: bool,
    allow_create_missing: bool,
) -> Result<(), String> {
    if seed_defaults {
        let existing_names: Vec<Option<String>> = sqlx::query_scalar(
            r#"SELECT "name" FROM "NetworkSiteType"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;
        let existing_lower: HashSet<String> = existing_names
            .into_iter()
            .flatten()
            .map(|n| n.trim().to_lowercase())
            .collect();

        for spec in DEFAULT_NETWORK_SITE_TYPES {
            if existing_lower.contains(&spec.name.to_lowercase()) {
                continue;
            }
            let slug = Slug::get_slug(spec.name, Some(100));
            sqlx::query(
                r#"INSERT INTO "NetworkSiteType" (
                       "_id", "version", "projectId", "name", "slug",
                       "description", "order", "isUnitLevel",
                       "parentNetworkSiteTypeId", "createdByActorType"
                   ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, NULL, 'System')"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(spec.name)
            .bind(&slug)
            .bind(spec.description)
            .bind(spec.order)
            .bind(spec.is_unit_level)
            .execute(pool)
            .await
            .map_err(error_text)?;
        }
    }

    let type_rows = sqlx::query(
        r#"SELECT "_id", "name", "order"
           FROM "NetworkSiteType"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(error_text)?;

    let mut by_name: HashMap<String, Uuid> = HashMap::new();
    let mut max_order: i32 = 0;
    for row in type_rows {
        let id: Uuid = row.try_get("_id").map_err(error_text)?;
        let name: Option<String> = row.try_get("name").map_err(error_text)?;
        let order: Option<i32> = row.try_get("order").map_err(error_text)?;
        if let Some(o) = order {
            max_order = max_order.max(o);
        }
        if let Some(name) = name {
            let key = name.trim().to_lowercase();
            if !key.is_empty() {
                by_name.entry(key).or_insert(id);
            }
        }
    }
    let mut next_order = max_order.saturating_add(1).max(1);

    let mut after_site_id: Option<Uuid> = None;
    let mut any_site_failed = false;
    loop {
        let site_rows = match after_site_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "siteType"
                   FROM "NetworkSite"
                   WHERE "projectId" = $1
                     AND "networkSiteTypeId" IS NULL
                     AND "deletedAt" IS NULL
                     AND "_id" > $3
                   ORDER BY "_id" ASC
                   LIMIT $2"#,
            )
            .bind(project_id)
            .bind(SITE_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "siteType"
                   FROM "NetworkSite"
                   WHERE "projectId" = $1
                     AND "networkSiteTypeId" IS NULL
                     AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $2"#,
            )
            .bind(project_id)
            .bind(SITE_PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        let len = site_rows.len();
        let mut last_id = None;
        for row in site_rows {
            let site_id: Uuid = row.try_get("_id").map_err(error_text)?;
            last_id = Some(site_id);
            let observed: Option<String> = row.try_get("siteType").map_err(error_text)?;
            let Some(observed) = observed else {
                continue;
            };
            let trimmed = observed.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = trimmed.to_lowercase();
            let type_id = if let Some(&existing_id) = by_name.get(&key) {
                existing_id
            } else if !allow_create_missing {
                tracing::warn!(
                    "BackfillNetworkSiteTypes: no NetworkSiteType matching '{trimmed}' in project {project_id} for site {site_id}"
                );
                continue;
            } else {
                let new_id = Uuid::new_v4();
                let slug = Slug::get_slug(trimmed, Some(100));
                match sqlx::query(
                    r#"INSERT INTO "NetworkSiteType" (
                           "_id", "version", "projectId", "name", "slug",
                           "order", "isUnitLevel", "parentNetworkSiteTypeId",
                           "createdByActorType"
                       ) VALUES ($1, 1, $2, $3, $4, $5, false, NULL, 'System')"#,
                )
                .bind(new_id)
                .bind(project_id)
                .bind(trimmed)
                .bind(&slug)
                .bind(next_order)
                .execute(pool)
                .await
                {
                    Ok(_) => {
                        by_name.insert(key, new_id);
                        next_order = next_order.saturating_add(1);
                        new_id
                    }
                    Err(err) => {
                        any_site_failed = true;
                        tracing::error!(
                            "BackfillNetworkSiteTypes: failed creating custom type '{trimmed}' in project {project_id}: {err}"
                        );
                        continue;
                    }
                }
            };

            if let Err(err) = sqlx::query(
                r#"UPDATE "NetworkSite"
                   SET "networkSiteTypeId" = $2,
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "deletedAt" IS NULL
                     AND "networkSiteTypeId" IS NULL
                     AND "siteType" = $3"#,
            )
            .bind(site_id)
            .bind(type_id)
            .bind(&observed)
            .execute(pool)
            .await
            {
                any_site_failed = true;
                tracing::error!(
                    "BackfillNetworkSiteTypes: failed updating site {site_id} in project {project_id}: {err}"
                );
            }
        }

        if (len as i64) < SITE_PAGE_SIZE {
            break;
        }
        after_site_id = last_id;
    }

    if any_site_failed {
        return Err(format!(
            "one or more NetworkSite updates failed in project {project_id}"
        ));
    }
    Ok(())
}

async fn backfill_network_site_types_with_options(
    pool: &PgPool,
    seed_defaults: bool,
    allow_create_missing: bool,
) -> Result<(), String> {
    let projects = fetch_active_project_ids(pool).await?;
    let mut failed_projects: Vec<Uuid> = Vec::new();
    for project_id in projects {
        if let Err(err) =
            backfill_site_types_for_project(pool, project_id, seed_defaults, allow_create_missing)
                .await
        {
            tracing::error!("BackfillNetworkSiteTypes: project {project_id} failed: {err}");
            failed_projects.push(project_id);
        }
    }
    if !failed_projects.is_empty() {
        return Err(format!(
            "BackfillNetworkSiteTypes failed for {} project(s): {:?}",
            failed_projects.len(),
            failed_projects
        ));
    }
    Ok(())
}

/// `BackfillNetworkSiteTypes`.
pub async fn backfill_network_site_types(pool: &PgPool) -> Result<(), String> {
    backfill_network_site_types_with_options(pool, true, true).await
}

#[derive(Debug, Clone)]
struct SiteTypeNode {
    id: Uuid,
    name: String,
    order: Option<i32>,
    is_unit_level: bool,
    parent_id: Option<Uuid>,
}

#[derive(Debug, Default)]
struct SiteTypeObservation {
    parent_type_ids: HashSet<Uuid>,
    saw_root_site: bool,
    saw_unresolved_parent: bool,
}

fn would_create_site_type_cycle(
    types_by_id: &HashMap<Uuid, SiteTypeNode>,
    child_id: Uuid,
    candidate_parent_id: Uuid,
) -> bool {
    let mut current = Some(candidate_parent_id);
    let mut visited = HashSet::new();
    while let Some(id) = current {
        if id == child_id {
            return true;
        }
        if !visited.insert(id) {
            return true;
        }
        current = types_by_id.get(&id).and_then(|n| n.parent_id);
    }
    false
}

fn existing_sites_would_invert(
    types_by_id: &HashMap<Uuid, SiteTypeNode>,
    sites: &[(Uuid, Option<Uuid>, Option<Uuid>)],
    site_type_by_site_id: &HashMap<Uuid, Option<Uuid>>,
    type_id: Uuid,
    candidate_parent_id: Uuid,
) -> bool {
    // Ancestors of candidate_parent_id (inclusive).
    let mut new_ancestors: HashSet<Uuid> = HashSet::new();
    let mut cur = Some(candidate_parent_id);
    while let Some(id) = cur {
        if !new_ancestors.insert(id) {
            break;
        }
        cur = types_by_id.get(&id).and_then(|n| n.parent_id);
    }

    // Descendants of type_id (inclusive) via BFS.
    let mut children_by_parent: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for node in types_by_id.values() {
        if let Some(pid) = node.parent_id {
            children_by_parent.entry(pid).or_default().push(node.id);
        }
    }
    let mut moved_subtree: HashSet<Uuid> = HashSet::new();
    let mut queue = VecDeque::new();
    queue.push_back(type_id);
    while let Some(id) = queue.pop_front() {
        if !moved_subtree.insert(id) {
            continue;
        }
        if let Some(children) = children_by_parent.get(&id) {
            for &c in children {
                queue.push_back(c);
            }
        }
    }

    for &(_, site_type_id, parent_site_id) in sites {
        let (Some(st), Some(ps)) = (site_type_id, parent_site_id) else {
            continue;
        };
        if !new_ancestors.contains(&st) {
            continue;
        }
        if let Some(Some(parent_st)) = site_type_by_site_id.get(&ps) {
            if moved_subtree.contains(parent_st) {
                return true;
            }
        }
    }
    false
}

async fn backfill_site_type_parents_for_project(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(), String> {
    let type_rows = sqlx::query(
        r#"SELECT "_id", "name", "order", "isUnitLevel", "parentNetworkSiteTypeId"
           FROM "NetworkSiteType"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(error_text)?;

    let mut types_by_id: HashMap<Uuid, SiteTypeNode> = HashMap::new();
    let mut types_by_name: HashMap<String, Uuid> = HashMap::new();
    for row in type_rows {
        let id: Uuid = row.try_get("_id").map_err(error_text)?;
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .map_err(error_text)?
            .unwrap_or_default();
        let order: Option<i32> = row.try_get("order").map_err(error_text)?;
        let is_unit_level: bool = row
            .try_get::<Option<bool>, _>("isUnitLevel")
            .map_err(error_text)?
            .unwrap_or(false);
        let parent_id: Option<Uuid> = row.try_get("parentNetworkSiteTypeId").map_err(error_text)?;
        let key = name.trim().to_lowercase();
        if !key.is_empty() {
            types_by_name.entry(key).or_insert(id);
        }
        types_by_id.insert(
            id,
            SiteTypeNode {
                id,
                name,
                order,
                is_unit_level,
                parent_id,
            },
        );
    }

    if types_by_id.is_empty() {
        return Ok(());
    }

    // Load all sites of the project.
    let mut sites: Vec<(Uuid, Option<Uuid>, Option<Uuid>)> = Vec::new();
    let mut site_type_by_site_id: HashMap<Uuid, Option<Uuid>> = HashMap::new();
    let mut after_site_id: Option<Uuid> = None;
    loop {
        let rows = match after_site_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "networkSiteTypeId", "parentSiteId"
                   FROM "NetworkSite"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "_id" > $3
                   ORDER BY "_id" ASC LIMIT $2"#,
            )
            .bind(project_id)
            .bind(SITE_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "networkSiteTypeId", "parentSiteId"
                   FROM "NetworkSite"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC LIMIT $2"#,
            )
            .bind(project_id)
            .bind(SITE_PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };
        let len = rows.len();
        let mut last = None;
        for row in rows {
            let sid: Uuid = row.try_get("_id").map_err(error_text)?;
            last = Some(sid);
            let tid: Option<Uuid> = row.try_get("networkSiteTypeId").map_err(error_text)?;
            let psid: Option<Uuid> = row.try_get("parentSiteId").map_err(error_text)?;
            site_type_by_site_id.insert(sid, tid);
            sites.push((sid, tid, psid));
        }
        if (len as i64) < SITE_PAGE_SIZE {
            break;
        }
        after_site_id = last;
    }

    let mut observations: HashMap<Uuid, SiteTypeObservation> = HashMap::new();
    for &(_, tid, psid) in &sites {
        let Some(tid) = tid else {
            continue;
        };
        let obs = observations.entry(tid).or_default();
        match psid {
            None => obs.saw_root_site = true,
            Some(parent_site_id) => match site_type_by_site_id.get(&parent_site_id) {
                Some(Some(parent_type_id)) => {
                    obs.parent_type_ids.insert(*parent_type_id);
                }
                _ => obs.saw_unresolved_parent = true,
            },
        }
    }

    // Order updates: defaults in creation order first, then remaining sorted by (order, name).
    let mut ordered_ids: Vec<Uuid> = Vec::with_capacity(types_by_id.len());
    let mut placed: HashSet<Uuid> = HashSet::new();
    for spec in DEFAULT_NETWORK_SITE_TYPES {
        if let Some(&id) = types_by_name.get(&spec.name.to_lowercase()) {
            if placed.insert(id) {
                ordered_ids.push(id);
            }
        }
    }
    let mut rest: Vec<Uuid> = types_by_id
        .keys()
        .copied()
        .filter(|id| !placed.contains(id))
        .collect();
    rest.sort_by(|a, b| {
        let na = &types_by_id[a];
        let nb = &types_by_id[b];
        na.order
            .unwrap_or(i32::MAX)
            .cmp(&nb.order.unwrap_or(i32::MAX))
            .then_with(|| na.name.cmp(&nb.name))
    });
    ordered_ids.extend(rest);

    for type_id in ordered_ids {
        let Some(node) = types_by_id.get(&type_id).cloned() else {
            continue;
        };
        if node.parent_id.is_some() {
            continue;
        }
        let candidate_parent_id = if let Some(obs) = observations.get(&type_id) {
            if !obs.saw_root_site && !obs.saw_unresolved_parent && obs.parent_type_ids.len() == 1 {
                obs.parent_type_ids.iter().next().copied()
            } else {
                if obs.saw_unresolved_parent
                    || obs.parent_type_ids.len() > 1
                    || (obs.saw_root_site && !obs.parent_type_ids.is_empty())
                {
                    tracing::warn!(
                        "BackfillNetworkSiteTypeParents: leaving parent unset for ambiguous site type {} in project {project_id}",
                        node.name
                    );
                }
                None
            }
        } else {
            let norm = node.name.trim().to_lowercase();
            DEFAULT_NETWORK_SITE_TYPES
                .iter()
                .find(|spec| spec.name.to_lowercase() == norm)
                .and_then(|spec| spec.default_parent)
                .and_then(|parent_name| types_by_name.get(&parent_name.to_lowercase()).copied())
        };

        let Some(parent_id) = candidate_parent_id else {
            continue;
        };
        if parent_id == type_id {
            continue;
        }
        let Some(parent_node) = types_by_id.get(&parent_id) else {
            continue;
        };
        if parent_node.is_unit_level {
            tracing::warn!(
                "BackfillNetworkSiteTypeParents: skipping unit-level parent {} for {} in project {project_id}",
                parent_node.name,
                node.name
            );
            continue;
        }
        if would_create_site_type_cycle(&types_by_id, type_id, parent_id) {
            tracing::warn!(
                "BackfillNetworkSiteTypeParents: skipping cyclic parent {} for {} in project {project_id}",
                parent_node.name,
                node.name
            );
            continue;
        }
        if existing_sites_would_invert(
            &types_by_id,
            &sites,
            &site_type_by_site_id,
            type_id,
            parent_id,
        ) {
            tracing::warn!(
                "BackfillNetworkSiteTypeParents: skipping inverting parent {} for {} in project {project_id}",
                parent_node.name,
                node.name
            );
            continue;
        }

        let next_sibling_order: i32 = sqlx::query_scalar(
            r#"SELECT (COALESCE(MAX("order"), 0) + 1)::int
               FROM "NetworkSiteType"
               WHERE "projectId" = $1
                 AND "parentNetworkSiteTypeId" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(parent_id)
        .fetch_one(pool)
        .await
        .map_err(error_text)?;

        let done = sqlx::query(
            r#"UPDATE "NetworkSiteType"
               SET "parentNetworkSiteTypeId" = $3,
                   "order" = $4,
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "projectId" = $2
                 AND "parentNetworkSiteTypeId" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(type_id)
        .bind(project_id)
        .bind(parent_id)
        .bind(next_sibling_order)
        .execute(pool)
        .await
        .map_err(error_text)?;

        if done.rows_affected() > 0 {
            if let Some(entry) = types_by_id.get_mut(&type_id) {
                entry.parent_id = Some(parent_id);
                entry.order = Some(next_sibling_order);
            }
        }
    }

    Ok(())
}

/// `BackfillNetworkSiteTypeParents`.
pub async fn backfill_network_site_type_parents(pool: &PgPool) -> Result<(), String> {
    backfill_network_site_types_with_options(pool, false, false).await?;
    let projects = fetch_active_project_ids(pool).await?;
    let mut failed_projects: Vec<Uuid> = Vec::new();
    for project_id in projects {
        if let Err(err) = backfill_site_type_parents_for_project(pool, project_id).await {
            tracing::error!("BackfillNetworkSiteTypeParents: project {project_id} failed: {err}");
            failed_projects.push(project_id);
        }
    }
    if !failed_projects.is_empty() {
        return Err(format!(
            "BackfillNetworkSiteTypeParents failed for {} project(s): {:?}",
            failed_projects.len(),
            failed_projects
        ));
    }
    Ok(())
}

// ============================================================================
// 3. BackfillNetworkDeviceRoles (#104)
// ============================================================================

struct DefaultDeviceRoleSpec {
    key: &'static str,
    name: &'static str,
    description: &'static str,
    topology_shape: &'static str,
    topology_icon: Option<&'static str>,
    is_core_layer: bool,
    is_snmp_walkable: bool,
    order: i32,
}

const DEFAULT_NETWORK_DEVICE_ROLES: &[DefaultDeviceRoleSpec] = &[
    DefaultDeviceRoleSpec {
        key: "router",
        name: "Router",
        description: "Routes packets between networks and subnets.",
        topology_shape: "circle",
        topology_icon: Some("router"),
        is_core_layer: true,
        is_snmp_walkable: true,
        order: 1,
    },
    DefaultDeviceRoleSpec {
        key: "switch",
        name: "Switch",
        description: "Forwards frames across ports inside a local network.",
        topology_shape: "rounded-square",
        topology_icon: Some("switch"),
        is_core_layer: false,
        is_snmp_walkable: true,
        order: 2,
    },
    DefaultDeviceRoleSpec {
        key: "firewall",
        name: "Firewall",
        description:
            "Inspects and enforces security policy on traffic crossing network boundaries.",
        topology_shape: "diamond",
        topology_icon: Some("firewall"),
        is_core_layer: true,
        is_snmp_walkable: true,
        order: 3,
    },
    DefaultDeviceRoleSpec {
        key: "wirelessAccessPoint",
        name: "Wireless AP",
        description: "Provides Wi-Fi access and bridges wireless clients onto the wired network.",
        topology_shape: "triangle",
        topology_icon: Some("wireless-access-point"),
        is_core_layer: false,
        is_snmp_walkable: true,
        order: 4,
    },
    DefaultDeviceRoleSpec {
        key: "loadBalancer",
        name: "Load balancer",
        description: "Distributes incoming client traffic across backend servers.",
        topology_shape: "hexagon",
        topology_icon: Some("load-balancer"),
        is_core_layer: true,
        is_snmp_walkable: true,
        order: 5,
    },
    DefaultDeviceRoleSpec {
        key: "server",
        name: "Server",
        description: "Runs applications, services, or virtualization workloads.",
        topology_shape: "tower",
        topology_icon: Some("server"),
        is_core_layer: false,
        is_snmp_walkable: true,
        order: 6,
    },
    DefaultDeviceRoleSpec {
        key: "storage",
        name: "Storage",
        description: "Provides shared block, file, or object storage to the network.",
        topology_shape: "cylinder",
        topology_icon: Some("storage"),
        is_core_layer: false,
        is_snmp_walkable: true,
        order: 7,
    },
    DefaultDeviceRoleSpec {
        key: "printer",
        name: "Printer",
        description: "Network-attached printer or multifunction printing device.",
        topology_shape: "rect",
        topology_icon: Some("printer"),
        is_core_layer: false,
        is_snmp_walkable: false,
        order: 8,
    },
    DefaultDeviceRoleSpec {
        key: "camera",
        name: "Camera",
        description: "IP security camera or video surveillance endpoint.",
        topology_shape: "rect",
        topology_icon: Some("camera"),
        is_core_layer: false,
        is_snmp_walkable: false,
        order: 9,
    },
    DefaultDeviceRoleSpec {
        key: "phone",
        name: "IP phone",
        description: "VoIP desk phone or conferencing handset.",
        topology_shape: "rect",
        topology_icon: Some("ip-phone"),
        is_core_layer: false,
        is_snmp_walkable: false,
        order: 10,
    },
    DefaultDeviceRoleSpec {
        key: "host",
        name: "Host",
        description: "General workstation, endpoint, or host connected to the network.",
        topology_shape: "rect",
        topology_icon: None,
        is_core_layer: false,
        is_snmp_walkable: false,
        order: 11,
    },
];

pub(crate) fn name_for_legacy_device_role_key(key: &str) -> String {
    let mut spaced = String::with_capacity(key.len() + 4);
    let mut prev_alnum_lower = false;
    for ch in key.chars() {
        if ch == '_' || ch == '-' {
            if !spaced.ends_with(' ') {
                spaced.push(' ');
            }
            prev_alnum_lower = false;
        } else if ch.is_ascii_uppercase() && prev_alnum_lower {
            spaced.push(' ');
            spaced.push(ch);
            prev_alnum_lower = false;
        } else {
            spaced.push(ch);
            prev_alnum_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        }
    }
    let trimmed = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = trimmed.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => {
            let mut out = first.to_uppercase().to_string();
            out.push_str(&chars.as_str().to_lowercase());
            out
        }
    }
}

/// `BackfillNetworkDeviceRoles`.
pub async fn backfill_network_device_roles(pool: &PgPool) -> Result<(), String> {
    let projects = fetch_active_project_ids(pool).await?;
    for project_id in projects {
        let existing_rows = match sqlx::query(
            r#"SELECT "_id", "key", "name", "order"
               FROM "NetworkDeviceRole"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "_id" ASC"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::error!(
                    "BackfillNetworkDeviceRoles: failed loading roles for project {project_id}: {err}"
                );
                continue;
            }
        };

        let mut existing_names: HashSet<String> = HashSet::new();
        let mut by_key: HashMap<String, Uuid> = HashMap::new();
        let mut max_order: i32 = 0;

        for row in existing_rows {
            let id: Uuid = match row.try_get("_id") {
                Ok(v) => v,
                Err(_) => continue,
            };
            let key: Option<String> = row.try_get("key").ok().flatten();
            let name: Option<String> = row.try_get("name").ok().flatten();
            let order: Option<i32> = row.try_get("order").ok().flatten();
            if let Some(o) = order {
                max_order = max_order.max(o);
            }
            if let Some(k) = key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                by_key.entry(k.to_lowercase()).or_insert(id);
            }
            if let Some(n) = name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                existing_names.insert(n.to_lowercase());
            }
        }

        for spec in DEFAULT_NETWORK_DEVICE_ROLES {
            let key_lower = spec.key.to_lowercase();
            let name_lower = spec.name.to_lowercase();
            if by_key.contains_key(&key_lower) || existing_names.contains(&name_lower) {
                continue;
            }
            let new_id = Uuid::new_v4();
            let slug = Slug::get_slug(spec.name, Some(100));
            if let Err(err) = sqlx::query(
                r#"INSERT INTO "NetworkDeviceRole" (
                       "_id", "version", "projectId", "key", "name", "slug",
                       "description", "topologyShape", "topologyIcon",
                       "isCoreLayer", "isSnmpWalkable", "order", "createdByActorType"
                   ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'System')"#,
            )
            .bind(new_id)
            .bind(project_id)
            .bind(spec.key)
            .bind(spec.name)
            .bind(&slug)
            .bind(spec.description)
            .bind(spec.topology_shape)
            .bind(spec.topology_icon)
            .bind(spec.is_core_layer)
            .bind(spec.is_snmp_walkable)
            .bind(spec.order)
            .execute(pool)
            .await
            {
                tracing::error!(
                    "BackfillNetworkDeviceRoles: failed seeding default role '{}' in project {project_id}: {err}",
                    spec.key
                );
                continue;
            }
            by_key.insert(key_lower, new_id);
            existing_names.insert(name_lower);
            max_order = max_order.max(spec.order);
        }

        let mut next_order = max_order.saturating_add(1).max(1);
        let mut after_device_id: Option<Uuid> = None;
        loop {
            let rows = match after_device_id {
                Some(cursor) => {
                    sqlx::query(
                        r#"SELECT "_id", "deviceRole"
                       FROM "NetworkDevice"
                       WHERE "projectId" = $1
                         AND "networkDeviceRoleId" IS NULL
                         AND "deletedAt" IS NULL
                         AND "_id" > $3
                       ORDER BY "_id" ASC
                       LIMIT $2"#,
                    )
                    .bind(project_id)
                    .bind(SITE_PAGE_SIZE)
                    .bind(cursor)
                    .fetch_all(pool)
                    .await
                }
                None => {
                    sqlx::query(
                        r#"SELECT "_id", "deviceRole"
                       FROM "NetworkDevice"
                       WHERE "projectId" = $1
                         AND "networkDeviceRoleId" IS NULL
                         AND "deletedAt" IS NULL
                       ORDER BY "_id" ASC
                       LIMIT $2"#,
                    )
                    .bind(project_id)
                    .bind(SITE_PAGE_SIZE)
                    .fetch_all(pool)
                    .await
                }
            };
            let rows = match rows {
                Ok(rows) => rows,
                Err(err) => {
                    tracing::error!(
                        "BackfillNetworkDeviceRoles: failed paging devices in project {project_id}: {err}"
                    );
                    break;
                }
            };
            let len = rows.len();
            let mut last = None;
            for row in rows {
                let device_id: Uuid = match row.try_get("_id") {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                last = Some(device_id);
                let legacy_raw: Option<String> = row.try_get("deviceRole").ok().flatten();
                let Some(legacy_trimmed) = legacy_raw
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let legacy_key = legacy_trimmed.to_lowercase();
                if legacy_key == "unknown" {
                    continue;
                }
                let role_id = if let Some(&id) = by_key.get(&legacy_key) {
                    id
                } else {
                    let new_id = Uuid::new_v4();
                    let role_name = name_for_legacy_device_role_key(legacy_trimmed);
                    let slug = Slug::get_slug(&role_name, Some(100));
                    match sqlx::query(
                        r#"INSERT INTO "NetworkDeviceRole" (
                               "_id", "version", "projectId", "key", "name", "slug",
                               "description", "isCoreLayer", "isSnmpWalkable", "order",
                               "createdByActorType"
                           ) VALUES ($1, 1, $2, $3, $4, $5, $6, false, true, $7, 'System')"#,
                    )
                    .bind(new_id)
                    .bind(project_id)
                    .bind(&legacy_key)
                    .bind(&role_name)
                    .bind(&slug)
                    .bind(
                        "Recovered from a device role that was set before roles were configurable.",
                    )
                    .bind(next_order)
                    .execute(pool)
                    .await
                    {
                        Ok(_) => {
                            by_key.insert(legacy_key, new_id);
                            next_order = next_order.saturating_add(1);
                            new_id
                        }
                        Err(err) => {
                            tracing::error!(
                                "BackfillNetworkDeviceRoles: failed creating recovered role '{legacy_trimmed}' in project {project_id}: {err}"
                            );
                            continue;
                        }
                    }
                };

                if let Err(err) = sqlx::query(
                    r#"UPDATE "NetworkDevice"
                       SET "networkDeviceRoleId" = $2,
                           "updatedAt" = now(),
                           "version" = "version" + 1
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(device_id)
                .bind(role_id)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        "BackfillNetworkDeviceRoles: failed updating device {device_id}: {err}"
                    );
                }
            }
            if (len as i64) < SITE_PAGE_SIZE {
                break;
            }
            after_device_id = last;
        }
    }
    Ok(())
}

// ============================================================================
// 5. NormalizeNetworkDeviceMonitoringMethod (#107)
// ============================================================================

/// `NormalizeNetworkDeviceMonitoringMethod`.
pub async fn normalize_network_device_monitoring_method(pool: &PgPool) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut updated: u64 = 0;

    loop {
        let rows = match after_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "monitoringMethod"
                   FROM "NetworkDevice"
                   WHERE "deletedAt" IS NULL AND "_id" > $2
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(SITE_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "monitoringMethod"
                   FROM "NetworkDevice"
                   WHERE "deletedAt" IS NULL
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(SITE_PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        let len = rows.len();
        let mut last = None;
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            last = Some(id);
            let method: Option<String> = row.try_get("monitoringMethod").map_err(error_text)?;
            let canonical = if method
                .as_deref()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("monitor")
            {
                "Monitor"
            } else {
                "Probe"
            };
            if method.as_deref() == Some(canonical) {
                continue;
            }
            match sqlx::query(
                r#"UPDATE "NetworkDevice"
                   SET "monitoringMethod" = $2,
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(canonical)
            .execute(pool)
            .await
            {
                Ok(done) => updated += done.rows_affected(),
                Err(err) => {
                    tracing::error!(
                        "NormalizeNetworkDeviceMonitoringMethod: failed updating device {id}: {err}"
                    );
                }
            }
        }
        if (len as i64) < SITE_PAGE_SIZE {
            break;
        }
        after_id = last;
    }

    tracing::info!("NormalizeNetworkDeviceMonitoringMethod: normalized {updated} device row(s).");
    Ok(())
}

// ============================================================================
// 6. RepairKubernetesDashboardClusterCpuTile (#116)
// ============================================================================

const K8S_CPU_OLD_TITLE: &str = "Cluster CPU (cores in use)";
const K8S_CPU_NEW_TITLE: &str = "Busiest Node CPU (cores, peak)";
const K8S_NODE_CPU_USAGE_METRIC: &str = "k8s.node.cpu.usage";

pub(crate) fn repair_k8s_cluster_cpu_tile_json(config: &mut Value) -> bool {
    let Some(components) = config
        .as_object_mut()
        .and_then(|o| o.get_mut("components"))
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let mut changed = false;
    for component in components {
        let Some(comp_obj) = component.as_object_mut() else {
            continue;
        };
        if comp_obj.get("componentType").and_then(Value::as_str) != Some("Value") {
            continue;
        }
        let Some(args) = comp_obj.get_mut("arguments").and_then(Value::as_object_mut) else {
            continue;
        };
        if args.get("title").and_then(Value::as_str) != Some(K8S_CPU_OLD_TITLE) {
            continue;
        }
        let Some(filter_data) = args
            .get_mut("metricQueryConfig")
            .and_then(Value::as_object_mut)
            .and_then(|q| q.get_mut("metricQueryData"))
            .and_then(Value::as_object_mut)
            .and_then(|d| d.get_mut("filterData"))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        if filter_data.get("metricName").and_then(Value::as_str) != Some(K8S_NODE_CPU_USAGE_METRIC)
            || filter_data.get("aggegationType").and_then(Value::as_str) != Some("Sum")
        {
            continue;
        }
        filter_data.insert(
            "aggegationType".to_string(),
            Value::String("Max".to_string()),
        );
        args.insert(
            "title".to_string(),
            Value::String(K8S_CPU_NEW_TITLE.to_string()),
        );
        changed = true;
    }
    changed
}

/// `RepairKubernetesDashboardClusterCpuTile`.
pub async fn repair_kubernetes_dashboard_cluster_cpu_tile(pool: &PgPool) -> Result<(), String> {
    let filter = json!({
        "components": [{
            "componentType": "Value",
            "arguments": {
                "title": K8S_CPU_OLD_TITLE,
                "metricQueryConfig": {
                    "metricQueryData": {
                        "filterData": {
                            "metricName": K8S_NODE_CPU_USAGE_METRIC,
                            "aggegationType": "Sum"
                        }
                    }
                }
            }
        }]
    });

    let ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Dashboard"
           WHERE "deletedAt" IS NULL
             AND "dashboardViewConfig" @> $1::jsonb
           ORDER BY "_id" ASC"#,
    )
    .bind(&filter)
    .fetch_all(pool)
    .await
    .map_err(error_text)?;

    let mut repaired: u64 = 0;
    for id in ids {
        let before: Option<Value> = match sqlx::query_scalar(
            r#"SELECT "dashboardViewConfig" FROM "Dashboard"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        {
            Ok(v) => v,
            Err(err) => {
                tracing::error!(
                    "RepairKubernetesDashboardClusterCpuTile: failed reading Dashboard {id}: {err}"
                );
                continue;
            }
        };
        let Some(before) = before else {
            continue;
        };
        let mut updated = before.clone();
        if !repair_k8s_cluster_cpu_tile_json(&mut updated) {
            continue;
        }
        match sqlx::query(
            r#"UPDATE "Dashboard"
               SET "dashboardViewConfig" = $2::jsonb,
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "dashboardViewConfig" = $3::jsonb"#,
        )
        .bind(id)
        .bind(&updated)
        .bind(&before)
        .execute(pool)
        .await
        {
            Ok(done) => repaired += done.rows_affected(),
            Err(err) => {
                tracing::error!(
                    "RepairKubernetesDashboardClusterCpuTile: failed updating Dashboard {id}: {err}"
                );
            }
        }
    }

    tracing::info!("RepairKubernetesDashboardClusterCpuTile: repaired {repaired} dashboard(s).");
    Ok(())
}

// ============================================================================
// 7. RewriteMeasurementPointsInTheirUnit (#124)
// ============================================================================

const MEASUREMENT_TABLES: &[&str] = &[
    "IncidentMeasurement",
    "AlertMeasurement",
    "ScheduledMaintenanceMeasurement",
];

const NON_SECONDS_UNIT_SPELLINGS: &[&str] = &[
    "minutes", "minute", "mins", "min", "hours", "hour", "hrs", "hr", "h", "days", "day", "d",
];

/// `RewriteMeasurementPointsInTheirUnit`.
pub async fn rewrite_measurement_points_in_their_unit(pool: &PgPool) -> Result<(), String> {
    let mut queued: u64 = 0;
    for &table in MEASUREMENT_TABLES {
        let sql = format!(
            r#"UPDATE "{table}"
               SET "backfillRequestedAt" = now(),
                   "backfillCursorCreatedAt" = NULL,
                   "backfillCursorId" = NULL,
                   "backfillCompletedAt" = NULL,
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "deletedAt" IS NULL
                 AND "unit" IS NOT NULL
                 AND LOWER(BTRIM("unit")) = ANY($1::text[])"#
        );
        match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(NON_SECONDS_UNIT_SPELLINGS)
            .execute(pool)
            .await
        {
            Ok(done) => queued += done.rows_affected(),
            Err(err) => {
                tracing::error!("RewriteMeasurementPointsInTheirUnit: failed on {table}: {err}");
            }
        }
    }
    tracing::info!("RewriteMeasurementPointsInTheirUnit: queued {queued} measurement backfill(s).");
    Ok(())
}

// ============================================================================
// 8. AddMissingIdsToMonitorSteps (#135)
// ============================================================================

fn is_missing_js_id(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Number(n)) => n.as_f64() == Some(0.0),
        _ => false,
    }
}

pub(crate) fn assign_missing_ids_in_monitor_steps(raw: &Value) -> Option<Value> {
    let mut cloned = raw.clone();
    let steps = cloned
        .as_object_mut()
        .and_then(|o| o.get_mut("value"))
        .and_then(Value::as_object_mut)
        .and_then(|v| v.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)?;

    let mut changed = false;
    for step_env in steps {
        let Some(step) = step_env
            .as_object_mut()
            .and_then(|o| o.get_mut("value"))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        if is_missing_js_id(step.get("id")) {
            step.insert("id".to_string(), Value::String(Uuid::new_v4().to_string()));
            changed = true;
        }
        let Some(criteria_list) = step
            .get_mut("monitorCriteria")
            .and_then(Value::as_object_mut)
            .and_then(|mc| mc.get_mut("value"))
            .and_then(Value::as_object_mut)
            .and_then(|v| v.get_mut("monitorCriteriaInstanceArray"))
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        for crit_env in criteria_list {
            let Some(crit) = crit_env
                .as_object_mut()
                .and_then(|o| o.get_mut("value"))
                .and_then(Value::as_object_mut)
            else {
                continue;
            };
            if is_missing_js_id(crit.get("id")) {
                crit.insert("id".to_string(), Value::String(Uuid::new_v4().to_string()));
                changed = true;
            }
            for list_key in ["incidents", "alerts"] {
                if let Some(items) = crit.get_mut(list_key).and_then(Value::as_array_mut) {
                    for item in items {
                        if let Some(item_obj) = item.as_object_mut() {
                            if is_missing_js_id(item_obj.get("id")) {
                                item_obj.insert(
                                    "id".to_string(),
                                    Value::String(Uuid::new_v4().to_string()),
                                );
                                changed = true;
                            }
                        }
                    }
                }
            }
        }
    }
    changed.then_some(cloned)
}

/// `AddMissingIdsToMonitorSteps`: processes `MonitorTemplate` first, then
/// `Monitor`, including soft-deleted rows, with CAS on `monitorSteps`.
pub async fn add_missing_ids_to_monitor_steps(pool: &PgPool) -> Result<(), String> {
    let mut updated: u64 = 0;
    for table in ["MonitorTemplate", "Monitor"] {
        let mut after_id: Option<Uuid> = None;
        let select_first = format!(
            r#"SELECT "_id", "monitorSteps" FROM "{table}"
               WHERE "monitorSteps" IS NOT NULL
               ORDER BY "_id" ASC LIMIT $1"#
        );
        let select_cursor = format!(
            r#"SELECT "_id", "monitorSteps" FROM "{table}"
               WHERE "monitorSteps" IS NOT NULL AND "_id" > $2
               ORDER BY "_id" ASC LIMIT $1"#
        );
        let update_sql = format!(
            r#"UPDATE "{table}"
               SET "monitorSteps" = $1::jsonb
               WHERE "_id" = $2 AND "monitorSteps" = $3::jsonb"#
        );

        loop {
            let rows = match after_id {
                Some(cursor) => sqlx::query(sqlx::AssertSqlSafe(select_cursor.as_str()))
                    .bind(PAGE_SIZE)
                    .bind(cursor)
                    .fetch_all(pool)
                    .await
                    .map_err(error_text)?,
                None => sqlx::query(sqlx::AssertSqlSafe(select_first.as_str()))
                    .bind(PAGE_SIZE)
                    .fetch_all(pool)
                    .await
                    .map_err(error_text)?,
            };

            let len = rows.len();
            let mut last = None;
            for row in rows {
                let id: Uuid = row.try_get("_id").map_err(error_text)?;
                last = Some(id);
                let before: Option<Value> = row.try_get("monitorSteps").map_err(error_text)?;
                let Some(before) = before else {
                    continue;
                };
                let Some(after) = assign_missing_ids_in_monitor_steps(&before) else {
                    continue;
                };
                match sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
                    .bind(&after)
                    .bind(id)
                    .bind(&before)
                    .execute(pool)
                    .await
                {
                    Ok(done) => updated += done.rows_affected(),
                    Err(err) => {
                        tracing::error!(
                            "AddMissingIdsToMonitorSteps: failed updating {table} {id}: {err}"
                        );
                    }
                }
            }
            if (len as i64) < PAGE_SIZE {
                break;
            }
            after_id = last;
        }
    }

    tracing::info!("AddMissingIdsToMonitorSteps: updated {updated} row(s).");
    Ok(())
}

// ============================================================================
// 9. RecordContainerPercentMetricUnits (#140)
// ============================================================================

/// `RecordContainerPercentMetricUnits`.
pub async fn record_container_percent_metric_units(pool: &PgPool) -> Result<(), String> {
    let queries = [
        r#"SELECT "_id" FROM "MetricType"
           WHERE "name" = 'container.memory.percent'
             AND "unit" = '1'
             AND "deletedAt" IS NULL
           ORDER BY "_id" ASC"#,
        r#"SELECT "_id" FROM "MetricType"
           WHERE "name" = 'container.cpu.percent'
             AND "unit" = '1'
             AND "deletedAt" IS NULL
           ORDER BY "_id" ASC"#,
        r#"SELECT "_id" FROM "MetricType"
           WHERE "name" = 'container.cpu.utilization'
             AND "description" = 'Percent of CPU used by the container.'
             AND "unit" = '1'
             AND "deletedAt" IS NULL
           ORDER BY "_id" ASC"#,
    ];

    let mut updated: u64 = 0;
    for select_sql in queries {
        let ids: Vec<Uuid> = match sqlx::query_scalar(select_sql).fetch_all(pool).await {
            Ok(ids) => ids,
            Err(err) => {
                tracing::error!("RecordContainerPercentMetricUnits: selection query failed: {err}");
                continue;
            }
        };
        for id in ids {
            match sqlx::query(
                r#"UPDATE "MetricType"
                   SET "unit" = '%',
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "unit" = '1'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .execute(pool)
            .await
            {
                Ok(done) => updated += done.rows_affected(),
                Err(err) => {
                    tracing::error!(
                        "RecordContainerPercentMetricUnits: failed updating MetricType {id}: {err}"
                    );
                }
            }
        }
    }

    tracing::info!("RecordContainerPercentMetricUnits: updated {updated} MetricType row(s).");
    Ok(())
}

// ============================================================================
// 10. FillSyntheticMonitorBrowsersAndScreenSizes (#150)
// ============================================================================

pub(crate) fn fill_synthetic_monitor_defaults(raw: &Value) -> Option<Value> {
    let mut cloned = raw.clone();
    let steps = cloned
        .as_object_mut()
        .and_then(|o| o.get_mut("value"))
        .and_then(Value::as_object_mut)
        .and_then(|v| v.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)?;

    let mut changed = false;
    for step_env in steps {
        let Some(step) = step_env
            .as_object_mut()
            .and_then(|o| o.get_mut("value"))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        let has_browsers = matches!(
            step.get("browserTypes"),
            Some(Value::Array(arr)) if !arr.is_empty()
        );
        if !has_browsers {
            step.insert("browserTypes".to_string(), json!(["Chromium"]));
            changed = true;
        }
        let has_screens = matches!(
            step.get("screenSizeTypes"),
            Some(Value::Array(arr)) if !arr.is_empty()
        );
        if !has_screens {
            step.insert("screenSizeTypes".to_string(), json!(["Desktop"]));
            changed = true;
        }
    }
    changed.then_some(cloned)
}

/// `FillSyntheticMonitorBrowsersAndScreenSizes`: processes `MonitorTemplate`
/// first, then `Monitor`, including soft-deleted rows, with CAS.
pub async fn fill_synthetic_monitor_browsers_and_screen_sizes(pool: &PgPool) -> Result<(), String> {
    let mut updated: u64 = 0;
    for table in ["MonitorTemplate", "Monitor"] {
        let mut after_id: Option<Uuid> = None;
        let select_first = format!(
            r#"SELECT "_id", "monitorSteps" FROM "{table}"
               WHERE "monitorType" = 'Synthetic Monitor'
                 AND "monitorSteps" IS NOT NULL
               ORDER BY "_id" ASC LIMIT $1"#
        );
        let select_cursor = format!(
            r#"SELECT "_id", "monitorSteps" FROM "{table}"
               WHERE "monitorType" = 'Synthetic Monitor'
                 AND "monitorSteps" IS NOT NULL
                 AND "_id" > $2
               ORDER BY "_id" ASC LIMIT $1"#
        );
        let update_sql = format!(
            r#"UPDATE "{table}"
               SET "monitorSteps" = $1::jsonb
               WHERE "_id" = $2 AND "monitorSteps" = $3::jsonb"#
        );

        loop {
            let rows = match after_id {
                Some(cursor) => sqlx::query(sqlx::AssertSqlSafe(select_cursor.as_str()))
                    .bind(PAGE_SIZE)
                    .bind(cursor)
                    .fetch_all(pool)
                    .await
                    .map_err(error_text)?,
                None => sqlx::query(sqlx::AssertSqlSafe(select_first.as_str()))
                    .bind(PAGE_SIZE)
                    .fetch_all(pool)
                    .await
                    .map_err(error_text)?,
            };

            let len = rows.len();
            let mut last = None;
            for row in rows {
                let id: Uuid = row.try_get("_id").map_err(error_text)?;
                last = Some(id);
                let before: Option<Value> = row.try_get("monitorSteps").map_err(error_text)?;
                let Some(before) = before else {
                    continue;
                };
                let Some(after) = fill_synthetic_monitor_defaults(&before) else {
                    continue;
                };
                match sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
                    .bind(&after)
                    .bind(id)
                    .bind(&before)
                    .execute(pool)
                    .await
                {
                    Ok(done) => updated += done.rows_affected(),
                    Err(err) => {
                        tracing::error!(
                            "FillSyntheticMonitorBrowsersAndScreenSizes: failed updating {table} {id}: {err}"
                        );
                    }
                }
            }
            if (len as i64) < PAGE_SIZE {
                break;
            }
            after_id = last;
        }
    }

    tracing::info!(
        "FillSyntheticMonitorBrowsersAndScreenSizes: updated {updated} synthetic monitor row(s)."
    );
    Ok(())
}

// ============================================================================
// 11. BindInfrastructureMonitorSteps (#157)
// ============================================================================

struct InfraBindingSpec {
    monitor_type: &'static str,
    step_key: &'static str,
    identifier_field: &'static str,
    table: &'static str,
    match_column: &'static str,
}

const INFRA_BINDING_SPECS: &[InfraBindingSpec] = &[
    InfraBindingSpec {
        monitor_type: "Host",
        step_key: "hostMonitor",
        identifier_field: "hostIdentifier",
        table: "Host",
        match_column: "hostIdentifier",
    },
    InfraBindingSpec {
        monitor_type: "Docker",
        step_key: "dockerMonitor",
        identifier_field: "hostIdentifier",
        table: "DockerHost",
        match_column: "hostIdentifier",
    },
    InfraBindingSpec {
        monitor_type: "Podman",
        step_key: "podmanMonitor",
        identifier_field: "hostIdentifier",
        table: "PodmanHost",
        match_column: "hostIdentifier",
    },
    InfraBindingSpec {
        monitor_type: "Kubernetes",
        step_key: "kubernetesMonitor",
        identifier_field: "clusterIdentifier",
        table: "KubernetesCluster",
        match_column: "clusterIdentifier",
    },
    InfraBindingSpec {
        monitor_type: "Docker Swarm",
        step_key: "dockerSwarmMonitor",
        identifier_field: "clusterIdentifier",
        table: "DockerSwarmCluster",
        match_column: "name",
    },
    InfraBindingSpec {
        monitor_type: "Proxmox",
        step_key: "proxmoxMonitor",
        identifier_field: "clusterIdentifier",
        table: "ProxmoxCluster",
        match_column: "name",
    },
    InfraBindingSpec {
        monitor_type: "OpenStack",
        step_key: "openstackMonitor",
        identifier_field: "cloudIdentifier",
        table: "OpenStackCloud",
        match_column: "name",
    },
    InfraBindingSpec {
        monitor_type: "VMware",
        step_key: "vmwareMonitor",
        identifier_field: "vcenterIdentifier",
        table: "VMwareVCenter",
        match_column: "name",
    },
    InfraBindingSpec {
        monitor_type: "XCP-ng",
        step_key: "xcpNgMonitor",
        identifier_field: "poolIdentifier",
        table: "XcpNgPool",
        match_column: "poolIdentifier",
    },
    InfraBindingSpec {
        monitor_type: "Ceph",
        step_key: "cephMonitor",
        identifier_field: "clusterIdentifier",
        table: "CephCluster",
        match_column: "name",
    },
    InfraBindingSpec {
        monitor_type: "Storage Array",
        step_key: "storageArrayMonitor",
        identifier_field: "arrayIdentifier",
        table: "StorageArray",
        match_column: "name",
    },
    InfraBindingSpec {
        monitor_type: "IoT Device",
        step_key: "iotMonitor",
        identifier_field: "fleetIdentifier",
        table: "IoTFleet",
        match_column: "name",
    },
];

async fn resolve_infra_resource_id(
    pool: &PgPool,
    spec: &InfraBindingSpec,
    project_id: Uuid,
    existing_resource_id: Option<&str>,
    identifier: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    if let Some(raw_id) = existing_resource_id {
        if let Ok(resource_uuid) = Uuid::parse_str(raw_id) {
            let by_id_sql = format!(
                r#"SELECT "_id", "{}" FROM "{}"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
                spec.match_column, spec.table
            );
            if let Some(row) = sqlx::query(sqlx::AssertSqlSafe(by_id_sql.as_str()))
                .bind(resource_uuid)
                .bind(project_id)
                .fetch_optional(pool)
                .await?
            {
                let value: Option<String> = row.try_get(spec.match_column)?;
                if value.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                    return Ok(Some(row.try_get("_id")?));
                }
            }
        }
    }

    let by_val_sql = format!(
        r#"SELECT "_id", "{}" FROM "{}"
           WHERE "projectId" = $1
             AND LOWER("{}") = $2
             AND "deletedAt" IS NULL
           LIMIT 1"#,
        spec.match_column, spec.table, spec.match_column
    );
    if let Some(row) = sqlx::query(sqlx::AssertSqlSafe(by_val_sql.as_str()))
        .bind(project_id)
        .bind(identifier.to_lowercase())
        .fetch_optional(pool)
        .await?
    {
        let value: Option<String> = row.try_get(spec.match_column)?;
        if value.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            return Ok(Some(row.try_get("_id")?));
        }
    }

    Ok(None)
}

/// `BindInfrastructureMonitorSteps`.
pub async fn bind_infrastructure_monitor_steps(pool: &PgPool) -> Result<(), String> {
    let monitor_types: Vec<&str> = INFRA_BINDING_SPECS.iter().map(|s| s.monitor_type).collect();
    let mut after_id: Option<Uuid> = None;
    let mut bound: u64 = 0;

    loop {
        let rows = match after_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "projectId", "monitorType", "monitorSteps"
                   FROM "Monitor"
                   WHERE "monitorSteps" IS NOT NULL
                     AND "monitorType" = ANY($2::text[])
                     AND "_id" > $3
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .bind(&monitor_types)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "projectId", "monitorType", "monitorSteps"
                   FROM "Monitor"
                   WHERE "monitorSteps" IS NOT NULL
                     AND "monitorType" = ANY($2::text[])
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .bind(&monitor_types)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        let len = rows.len();
        let mut last = None;

        for row in rows {
            let monitor_id: Uuid = row.try_get("_id").map_err(error_text)?;
            last = Some(monitor_id);
            let project_id: Option<Uuid> = row.try_get("projectId").map_err(error_text)?;
            let monitor_type: Option<String> = row.try_get("monitorType").map_err(error_text)?;
            let before: Option<Value> = row.try_get("monitorSteps").map_err(error_text)?;
            let (Some(project_id), Some(monitor_type), Some(before)) =
                (project_id, monitor_type, before)
            else {
                continue;
            };
            let Some(spec) = INFRA_BINDING_SPECS
                .iter()
                .find(|s| s.monitor_type == monitor_type)
            else {
                continue;
            };

            let mut updated = before.clone();
            let mut changed = false;
            let mut lookup_failed = false;

            if let Some(steps) = updated
                .as_object_mut()
                .and_then(|o| o.get_mut("value"))
                .and_then(Value::as_object_mut)
                .and_then(|v| v.get_mut("monitorStepsInstanceArray"))
                .and_then(Value::as_array_mut)
            {
                for step_env in steps {
                    let Some(config) = step_env
                        .as_object_mut()
                        .and_then(|o| o.get_mut("value"))
                        .and_then(Value::as_object_mut)
                        .and_then(|s| s.get_mut(spec.step_key))
                        .and_then(Value::as_object_mut)
                    else {
                        continue;
                    };
                    let Some(identifier) = config
                        .get(spec.identifier_field)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                    else {
                        continue;
                    };
                    let existing_resource_id = config
                        .get("resourceId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);

                    match resolve_infra_resource_id(
                        pool,
                        spec,
                        project_id,
                        existing_resource_id.as_deref(),
                        &identifier,
                    )
                    .await
                    {
                        Ok(Some(matched_id)) => {
                            let id_str = matched_id.to_string();
                            if config.get("resourceId").and_then(Value::as_str)
                                != Some(id_str.as_str())
                            {
                                config.insert("resourceId".to_string(), Value::String(id_str));
                                changed = true;
                            }
                        }
                        Ok(None) => {
                            if config.remove("resourceId").is_some() {
                                changed = true;
                            }
                        }
                        Err(err) => {
                            lookup_failed = true;
                            tracing::error!(
                                "BindInfrastructureMonitorSteps: lookup failed on {} for monitor {monitor_id}: {err}",
                                spec.table
                            );
                            break;
                        }
                    }
                }
            }

            if lookup_failed || !changed {
                continue;
            }

            match sqlx::query(
                r#"UPDATE "Monitor"
                   SET "monitorSteps" = $1::jsonb
                   WHERE "_id" = $2 AND "monitorSteps" = $3::jsonb"#,
            )
            .bind(&updated)
            .bind(monitor_id)
            .bind(&before)
            .execute(pool)
            .await
            {
                Ok(done) => bound += done.rows_affected(),
                Err(err) => {
                    tracing::error!(
                        "BindInfrastructureMonitorSteps: failed updating monitor {monitor_id}: {err}"
                    );
                }
            }
        }

        if (len as i64) < PAGE_SIZE {
            break;
        }
        after_id = last;
    }

    tracing::info!("BindInfrastructureMonitorSteps: bound {bound} monitor(s).");
    Ok(())
}

// ============================================================================
// 12. RestoreNamespaceMetricMonitorTotals (#160)
// ============================================================================

const AZURE_RESOURCE_ID_ATTR: &str = "azuremonitor.resource_id";
const NAMES_AZURE_RESOURCE_LIKE: &str = r#"%"azuremonitor.resource_id"%"#;

struct NamespaceResourceSpec {
    arm_type: &'static str,
    label: &'static str,
    each: &'static str,
    one: &'static str,
    counts: &'static [&'static str],
    amounts: &'static [&'static str],
}

const NAMESPACE_SPECS: &[NamespaceResourceSpec] = &[
    NamespaceResourceSpec {
        arm_type: "microsoft.servicebus/namespaces",
        label: "Service Bus Namespace",
        each: "queue and topic",
        one: "queue",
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
    NamespaceResourceSpec {
        arm_type: "microsoft.eventhub/namespaces",
        label: "Event Hubs Namespace",
        each: "event hub",
        one: "event hub",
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
];

fn is_namespace_summed_metric(spec: &NamespaceResourceSpec, metric_lower: &str) -> bool {
    for &base in spec.counts {
        let norm = base.replace(' ', "_").to_ascii_lowercase();
        if metric_lower == format!("azure_{norm}_total")
            || metric_lower == format!("azure_{norm}_count")
        {
            return true;
        }
    }
    for &base in spec.amounts {
        let norm = base.replace(' ', "_").to_ascii_lowercase();
        if metric_lower == format!("azure_{norm}_average")
            || metric_lower == format!("azure_{norm}_minimum")
            || metric_lower == format!("azure_{norm}_maximum")
            || metric_lower == format!("azure_{norm}_total")
        {
            return true;
        }
    }
    false
}

fn parse_azure_arm_resource(resource_id: &str) -> Option<(String, String)> {
    let segments: Vec<&str> = resource_id
        .trim()
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    if segments.len() < 2
        || !segments[0].eq_ignore_ascii_case("subscriptions")
        || segments[1].is_empty()
    {
        return None;
    }
    let providers_idx = segments
        .iter()
        .enumerate()
        .skip(2)
        .filter(|(_, s)| s.eq_ignore_ascii_case("providers"))
        .map(|(i, _)| i)
        .next_back()?;
    let namespace = *segments.get(providers_idx + 1)?;
    let rest = &segments[providers_idx + 2..];
    if namespace.is_empty() || rest.len() < 2 || !rest.len().is_multiple_of(2) {
        return None;
    }
    let mut types = Vec::with_capacity(rest.len() / 2);
    let mut last_name = "";
    for [kind, name] in rest.as_chunks::<2>().0 {
        types.push(*kind);
        last_name = *name;
    }
    if last_name.is_empty() {
        return None;
    }
    let full_type = format!("{namespace}/{}", types.join("/")).to_ascii_lowercase();
    Some((full_type, last_name.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RestoredNamespaceMetric {
    pub arm_type: &'static str,
    pub resource_name: String,
    pub metric_name: String,
}

pub(crate) fn restore_namespace_metric_totals(
    monitor_steps: &mut Value,
) -> Vec<RestoredNamespaceMetric> {
    let mut restored = Vec::new();
    for mm in stored_metric_monitors_mut(monitor_steps) {
        if !is_minute_read_interval(mm) {
            continue;
        }
        let Some(query_configs) = mm
            .get_mut("metricViewConfig")
            .and_then(Value::as_object_mut)
            .and_then(|v| v.get_mut("queryConfigs"))
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        for query in query_configs {
            let Some(filter_data) = query
                .as_object_mut()
                .and_then(|q| q.get_mut("metricQueryData"))
                .and_then(Value::as_object_mut)
                .and_then(|mqd| mqd.get_mut("filterData"))
                .and_then(Value::as_object_mut)
            else {
                continue;
            };
            let is_average = match filter_data.get("aggegationType") {
                None | Some(Value::Null) => true,
                Some(Value::String(s)) if s.is_empty() || s == "Avg" => true,
                _ => false,
            };
            if !is_average {
                continue;
            }
            let Some(metric_name) = filter_data
                .get("metricName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
            else {
                continue;
            };
            let Some(resource_id) = filter_data
                .get("attributes")
                .and_then(Value::as_object)
                .and_then(|a| a.get(AZURE_RESOURCE_ID_ATTR))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let Some((arm_type, resource_name)) = parse_azure_arm_resource(resource_id) else {
                continue;
            };
            let Some(spec) = NAMESPACE_SPECS.iter().find(|s| s.arm_type == arm_type) else {
                continue;
            };
            if !is_namespace_summed_metric(spec, &metric_name.to_ascii_lowercase()) {
                continue;
            }
            filter_data.insert(
                "aggegationType".to_string(),
                Value::String("Sum".to_string()),
            );
            restored.push(RestoredNamespaceMetric {
                arm_type: spec.arm_type,
                resource_name,
                metric_name,
            });
        }
    }
    restored
}

pub(crate) fn namespace_metric_feed_markdown(restored: &[RestoredNamespaceMetric]) -> String {
    let mut grouped: Vec<(&'static str, String, Vec<String>)> = Vec::new();
    for item in restored {
        if let Some((_, _, metrics)) = grouped
            .iter_mut()
            .find(|(arm, name, _)| *arm == item.arm_type && *name == item.resource_name)
        {
            if !metrics.contains(&item.metric_name) {
                metrics.push(item.metric_name.clone());
            }
        } else {
            grouped.push((
                item.arm_type,
                item.resource_name.clone(),
                vec![item.metric_name.clone()],
            ));
        }
    }

    let lines: Vec<MarkdownText> = grouped
        .iter()
        .filter_map(|(arm_type, name, metrics)| {
            let spec = NAMESPACE_SPECS.iter().find(|s| s.arm_type == *arm_type)?;
            let codes: Vec<MarkdownText> = metrics.iter().map(|m| FeedMarkdown::code(m)).collect();
            let code_args: Vec<MarkdownArg<'_>> =
                codes.iter().map(MarkdownArg::Markdown).collect();
            let list = if code_args.len() < 2 {
                FeedMarkdown::join(&code_args, ", ")
            } else {
                let head = FeedMarkdown::join(&code_args[..code_args.len() - 1], ", ");
                let tail = &codes[codes.len() - 1];
                FeedMarkdown::builder()
                    .markdown(&head)
                    .lit(" and ")
                    .markdown(tail)
                    .build()
            };
            Some(
                FeedMarkdown::builder()
                    .lit("Azure reports the metrics of the ")
                    .lit(spec.label)
                    .lit(" **")
                    .text(name)
                    .lit("** once per ")
                    .lit(spec.each)
                    .lit(", so their **Avg** is the average ")
                    .lit(spec.one)
                    .lit(". This monitor now reads ")
                    .markdown(&list)
                    .lit(" with **Sum**, which adds them up, as the namespace's **Metrics** tab does.")
                    .build(),
            )
        })
        .collect();

    let line_args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    let body = FeedMarkdown::join(&line_args, "\n\n");
    let heading = if grouped.len() > 1 {
        "each namespace's total"
    } else {
        "the namespace's total"
    };

    FeedMarkdown::builder()
        .lit("📊 **This monitor now reads ")
        .lit(heading)
        .lit(".**\n\n")
        .markdown(&body)
        .lit("\n\nIts criteria are unchanged.")
        .build()
        .into_string()
}

/// `RestoreNamespaceMetricMonitorTotals`.
pub async fn restore_namespace_metric_monitor_totals(pool: &PgPool) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut moved: usize = 0;

    loop {
        let rows = match after_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "projectId", "monitorSteps"
                   FROM "Monitor"
                   WHERE "monitorSteps" IS NOT NULL
                     AND "monitorType" = 'Metrics'
                     AND "monitorSteps"::text LIKE $2
                     AND "_id" > $3
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .bind(NAMES_AZURE_RESOURCE_LIKE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "projectId", "monitorSteps"
                   FROM "Monitor"
                   WHERE "monitorSteps" IS NOT NULL
                     AND "monitorType" = 'Metrics'
                     AND "monitorSteps"::text LIKE $2
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .bind(NAMES_AZURE_RESOURCE_LIKE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        let len = rows.len();
        let mut last = None;
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            last = Some(id);
            let project_id: Option<Uuid> = row.try_get("projectId").map_err(error_text)?;
            let before: Option<Value> = row.try_get("monitorSteps").map_err(error_text)?;
            let (Some(project_id), Some(before)) = (project_id, before) else {
                continue;
            };
            let mut updated = before.clone();
            let restored = restore_namespace_metric_totals(&mut updated);
            if restored.is_empty() {
                continue;
            }
            match sqlx::query(
                r#"UPDATE "Monitor"
                   SET "monitorSteps" = $1::jsonb
                   WHERE "_id" = $2 AND "monitorSteps" = $3::jsonb"#,
            )
            .bind(&updated)
            .bind(id)
            .bind(&before)
            .execute(pool)
            .await
            {
                Ok(done) if done.rows_affected() > 0 => {
                    moved += 1;
                    let md = namespace_metric_feed_markdown(&restored);
                    if let Err(err) = insert_monitor_feed(pool, project_id, id, &md).await {
                        tracing::error!(
                            "RestoreNamespaceMetricMonitorTotals: failed writing feed for monitor {id}: {err}"
                        );
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::error!(
                        "RestoreNamespaceMetricMonitorTotals: failed updating monitor {id}: {err}"
                    );
                }
            }
        }
        if (len as i64) < PAGE_SIZE {
            break;
        }
        after_id = last;
    }

    tracing::info!("RestoreNamespaceMetricMonitorTotals: restored {moved} monitor(s).");
    Ok(())
}

// ============================================================================
// 13. ClearMonitorGroupOnMonitorStatusPageResources (#163)
// ============================================================================

/// `ClearMonitorGroupOnMonitorStatusPageResources`.
pub async fn clear_monitor_group_on_monitor_status_page_resources(
    pool: &PgPool,
) -> Result<(), String> {
    let count: i64 = sqlx::query_scalar(
        r#"WITH "cleared" AS (
               UPDATE "StatusPageResource"
               SET "monitorGroupId" = NULL
               WHERE "monitorId" IS NOT NULL
                 AND "monitorGroupId" IS NOT NULL
               RETURNING "_id"
           )
           SELECT COUNT(*)::bigint FROM "cleared""#,
    )
    .fetch_one(pool)
    .await
    .map_err(error_text)?;

    tracing::info!(
        "ClearMonitorGroupOnMonitorStatusPageResources: cleared monitorGroupId on {count} row(s)."
    );
    Ok(())
}

// ============================================================================
// 14. BackfillNetworkEndpointCoarseLastSeenAt (#171)
// ============================================================================

/// `BackfillNetworkEndpointCoarseLastSeenAt`: keyset-paged backfill with 3
/// attempts per page (fails migration if all 3 attempts fail).
pub async fn backfill_network_endpoint_coarse_last_seen_at(pool: &PgPool) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut total_written: i64 = 0;

    loop {
        let mut attempt = 0usize;
        let (read, written, last_id): (i32, i32, Option<Uuid>) = loop {
            attempt += 1;
            let res = match after_id {
                Some(cursor) => {
                    sqlx::query_as::<_, (i32, i32, Option<Uuid>)>(
                        r#"WITH "page" AS (
                           SELECT "_id"
                           FROM "NetworkEndpoint"
                           WHERE "deletedAt" IS NULL
                             AND "coarseLastSeenAt" IS NULL
                             AND "lastSeenAt" IS NOT NULL
                             AND "_id" > $2
                           ORDER BY "_id" ASC
                           LIMIT $1
                       ),
                       "written" AS (
                           UPDATE "NetworkEndpoint" AS e
                           SET "coarseLastSeenAt" = e."lastSeenAt"
                           FROM "page" AS p
                           WHERE e."_id" = p."_id"
                             AND e."coarseLastSeenAt" IS NULL
                           RETURNING e."_id"
                       )
                       SELECT
                           (SELECT COUNT(*) FROM "page")::int,
                           (SELECT COUNT(*) FROM "written")::int,
                           (SELECT p."_id" FROM "page" AS p ORDER BY p."_id" DESC LIMIT 1)"#,
                    )
                    .bind(LARGE_PAGE_SIZE)
                    .bind(cursor)
                    .fetch_one(pool)
                    .await
                }
                None => {
                    sqlx::query_as::<_, (i32, i32, Option<Uuid>)>(
                        r#"WITH "page" AS (
                           SELECT "_id"
                           FROM "NetworkEndpoint"
                           WHERE "deletedAt" IS NULL
                             AND "coarseLastSeenAt" IS NULL
                             AND "lastSeenAt" IS NOT NULL
                           ORDER BY "_id" ASC
                           LIMIT $1
                       ),
                       "written" AS (
                           UPDATE "NetworkEndpoint" AS e
                           SET "coarseLastSeenAt" = e."lastSeenAt"
                           FROM "page" AS p
                           WHERE e."_id" = p."_id"
                             AND e."coarseLastSeenAt" IS NULL
                           RETURNING e."_id"
                       )
                       SELECT
                           (SELECT COUNT(*) FROM "page")::int,
                           (SELECT COUNT(*) FROM "written")::int,
                           (SELECT p."_id" FROM "page" AS p ORDER BY p."_id" DESC LIMIT 1)"#,
                    )
                    .bind(LARGE_PAGE_SIZE)
                    .fetch_one(pool)
                    .await
                }
            };
            match res {
                Ok(v) => break v,
                Err(err) if attempt < COARSE_LAST_SEEN_PAGE_ATTEMPTS => {
                    tracing::warn!(
                        "BackfillNetworkEndpointCoarseLastSeenAt: page attempt {attempt} failed: {err}"
                    );
                }
                Err(err) => {
                    return Err(format!(
                        "BackfillNetworkEndpointCoarseLastSeenAt failed after {attempt} attempts: {err}"
                    ));
                }
            }
        };

        total_written += i64::from(written);
        if i64::from(read) < LARGE_PAGE_SIZE || last_id.is_none() {
            break;
        }
        after_id = last_id;
    }

    tracing::info!(
        "BackfillNetworkEndpointCoarseLastSeenAt: backfilled {total_written} NetworkEndpoint row(s)."
    );
    Ok(())
}

// ============================================================================
// 15. BackfillMonitorFirstMeasuredAt (#182)
// ============================================================================

const STAMP_MEASURED_MONITORS_SQL: &str = r#"UPDATE "Monitor" AS "monitor"
SET "firstMeasuredAt" = COALESCE("monitor"."createdAt", now())
WHERE "monitor"."_id" = ANY($1::uuid[])
  AND "monitor"."firstMeasuredAt" IS NULL
  AND (
    "monitor"."monitorType" = 'Manual'
    OR "monitor"."serverMonitorRequestReceivedAt" IS NOT NULL
    OR "monitor"."incomingMonitorRequest" IS NOT NULL
    OR "monitor"."incomingRequestWithSecretAt" IS NOT NULL
    OR "monitor"."incomingRequestWithoutSecretAt" IS NOT NULL
    OR "monitor"."incomingEmailMonitorLastEmailReceivedAt" IS NOT NULL
    OR "monitor"."incomingEmailMonitorRequest" IS NOT NULL
    OR "monitor"."telemetryMonitorLastMonitorAt" IS NOT NULL
    OR EXISTS (
      SELECT 1
      FROM "MonitorProbe" AS "probe"
      WHERE "probe"."monitorId" = "monitor"."_id"
        AND "probe"."lastMonitoringLog" IS NOT NULL
        AND "probe"."lastMonitoringLog" <> '{}'::jsonb
        AND "probe"."lastMonitoringLog" <> 'null'::jsonb
    )
    OR EXISTS (
      SELECT 1
      FROM "MonitorStatusTimeline" AS "timeline"
      WHERE "timeline"."monitorId" = "monitor"."_id"
      OFFSET 1 LIMIT 1
    )
  )"#;

/// `BackfillMonitorFirstMeasuredAt` (intentionally includes soft-deleted rows).
pub async fn backfill_monitor_first_measured_at(pool: &PgPool) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut stamped: u64 = 0;

    loop {
        let ids: Vec<Uuid> = match after_id {
            Some(cursor) => sqlx::query_scalar(
                r#"SELECT "_id" FROM "Monitor" WHERE "_id" > $2 ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => {
                sqlx::query_scalar(r#"SELECT "_id" FROM "Monitor" ORDER BY "_id" ASC LIMIT $1"#)
                    .bind(PAGE_SIZE)
                    .fetch_all(pool)
                    .await
                    .map_err(error_text)?
            }
        };

        if ids.is_empty() {
            break;
        }
        let len = ids.len();
        let last = ids.last().copied();
        match sqlx::query(STAMP_MEASURED_MONITORS_SQL)
            .bind(&ids)
            .execute(pool)
            .await
        {
            Ok(done) => stamped += done.rows_affected(),
            Err(err) => {
                tracing::error!(
                    "BackfillMonitorFirstMeasuredAt: failed stamping page after {:?}: {err}",
                    after_id
                );
            }
        }
        if (len as i64) < PAGE_SIZE {
            break;
        }
        after_id = last;
    }

    tracing::info!("BackfillMonitorFirstMeasuredAt: stamped {stamped} monitor(s).");
    Ok(())
}

// ============================================================================
// 16. BackfillMonitorFirstMeasuredAtForUptimeHistory (#183)
// ============================================================================

const STAMP_MONITORS_MEASURED_BEFORE_SQL: &str = r#"UPDATE "Monitor" AS "monitor"
SET "firstMeasuredAt" = "monitor"."createdAt"
WHERE "monitor"."_id" = ANY($1::uuid[])
  AND "monitor"."monitorType" <> 'Manual'
  AND "monitor"."createdAt" IS NOT NULL
  AND "monitor"."createdAt" < $2::timestamptz
  AND (
    "monitor"."firstMeasuredAt" IS NULL
    OR "monitor"."firstMeasuredAt" > "monitor"."createdAt"
  )
  AND (
    (
      "monitor"."firstMeasuredAt" IS NOT NULL
      AND "monitor"."firstMeasuredAt" <= $2::timestamptz
    )
    OR "monitor"."monitorType" = 'Probe Status'
    OR (
      "monitor"."monitorType" = 'Network Device'
      AND EXISTS (
        SELECT 1
        FROM "MonitorNetworkDevice" AS "link"
        JOIN "NetworkDevice" AS "device"
          ON "device"."_id" = "link"."networkDeviceId"
        WHERE "link"."monitorId" = "monitor"."_id"
          AND (
            "device"."lastPolledAt" IS NOT NULL
            OR "device"."lastPollReceivedAt" IS NOT NULL
            OR "device"."lastSeenAt" IS NOT NULL
          )
      )
    )
  )"#;

/// `BackfillMonitorFirstMeasuredAtForUptimeHistory` (includes soft-deleted rows).
pub async fn backfill_monitor_first_measured_at_for_uptime_history(
    pool: &PgPool,
) -> Result<(), String> {
    let backfill_finished_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT MIN("executedAt")
           FROM "DataMigrations"
           WHERE "name" = 'BackfillMonitorFirstMeasuredAt'
             AND "executed" = true
             AND "deletedAt" IS NULL"#,
    )
    .fetch_one(pool)
    .await
    .map_err(error_text)?;

    let Some(backfill_finished_at) = backfill_finished_at else {
        tracing::info!(
            "BackfillMonitorFirstMeasuredAtForUptimeHistory: BackfillMonitorFirstMeasuredAt has no executedAt timestamp; skipping."
        );
        return Ok(());
    };

    let mut after_id: Option<Uuid> = None;
    let mut stamped: u64 = 0;

    loop {
        let ids: Vec<Uuid> = match after_id {
            Some(cursor) => sqlx::query_scalar(
                r#"SELECT "_id" FROM "Monitor" WHERE "_id" > $2 ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => {
                sqlx::query_scalar(r#"SELECT "_id" FROM "Monitor" ORDER BY "_id" ASC LIMIT $1"#)
                    .bind(PAGE_SIZE)
                    .fetch_all(pool)
                    .await
                    .map_err(error_text)?
            }
        };

        if ids.is_empty() {
            break;
        }
        let len = ids.len();
        let last = ids.last().copied();
        match sqlx::query(STAMP_MONITORS_MEASURED_BEFORE_SQL)
            .bind(&ids)
            .bind(backfill_finished_at)
            .execute(pool)
            .await
        {
            Ok(done) => stamped += done.rows_affected(),
            Err(err) => {
                tracing::error!(
                    "BackfillMonitorFirstMeasuredAtForUptimeHistory: failed stamping page after {:?}: {err}",
                    after_id
                );
            }
        }
        if (len as i64) < PAGE_SIZE {
            break;
        }
        after_id = last;
    }

    tracing::info!("BackfillMonitorFirstMeasuredAtForUptimeHistory: stamped {stamped} monitor(s).");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_for_legacy_device_role_key_formats_camel_and_snake_cases() {
        assert_eq!(
            name_for_legacy_device_role_key("wirelessAccessPoint"),
            "Wireless access point"
        );
        assert_eq!(
            name_for_legacy_device_role_key("core_router-1"),
            "Core router 1"
        );
    }

    #[test]
    fn repair_k8s_cluster_cpu_tile_rewrites_only_matching_sum_tile() {
        let mut cfg = json!({
            "components": [
                {
                    "componentType": "Value",
                    "arguments": {
                        "title": "Cluster CPU (cores in use)",
                        "metricQueryConfig": {
                            "metricQueryData": {
                                "filterData": {
                                    "metricName": "k8s.node.cpu.usage",
                                    "aggegationType": "Sum"
                                }
                            }
                        }
                    }
                }
            ]
        });
        assert!(repair_k8s_cluster_cpu_tile_json(&mut cfg));
        assert_eq!(
            cfg["components"][0]["arguments"]["title"],
            json!("Busiest Node CPU (cores, peak)")
        );
        assert_eq!(
            cfg["components"][0]["arguments"]["metricQueryConfig"]["metricQueryData"]["filterData"]
                ["aggegationType"],
            json!("Max")
        );
        assert!(!repair_k8s_cluster_cpu_tile_json(&mut cfg));
    }

    #[test]
    fn assign_missing_ids_and_fill_synthetic_defaults_are_idempotent() {
        let mut steps = json!({
            "value": {
                "monitorStepsInstanceArray": [
                    {
                        "value": {
                            "id": "",
                            "browserTypes": [],
                            "monitorCriteria": {
                                "value": {
                                    "monitorCriteriaInstanceArray": [
                                        {
                                            "value": {
                                                "incidents": [{"title": "Down"}],
                                                "alerts": [{"id": "keep-me"}]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }
                ]
            }
        });

        let with_ids = assign_missing_ids_in_monitor_steps(&steps);
        assert!(with_ids.is_some());
        if let Some(updated) = with_ids {
            assert!(assign_missing_ids_in_monitor_steps(&updated).is_none());
            assert_eq!(
                updated["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]
                    ["value"]["monitorCriteriaInstanceArray"][0]["value"]["alerts"][0]["id"],
                json!("keep-me")
            );
            steps = updated;
        }

        let with_browsers = fill_synthetic_monitor_defaults(&steps);
        assert!(with_browsers.is_some());
        if let Some(updated) = with_browsers {
            assert_eq!(
                updated["value"]["monitorStepsInstanceArray"][0]["value"]["browserTypes"],
                json!(["Chromium"])
            );
            assert_eq!(
                updated["value"]["monitorStepsInstanceArray"][0]["value"]["screenSizeTypes"],
                json!(["Desktop"])
            );
            assert!(fill_synthetic_monitor_defaults(&updated).is_none());
        }
    }

    #[test]
    fn restore_namespace_metric_totals_updates_service_bus_and_builds_feed() {
        let mut steps = json!({
            "value": {
                "monitorStepsInstanceArray": [{
                    "value": {
                        "metricMonitor": {
                            "rollingTime": "Past 1 Hour",
                            "metricViewConfig": {
                                "queryConfigs": [{
                                    "metricQueryData": {
                                        "filterData": {
                                            "metricName": "azure_incomingmessages_total",
                                            "aggegationType": "Avg",
                                            "attributes": {
                                                "azuremonitor.resource_id": "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.ServiceBus/namespaces/orders-bus"
                                            }
                                        }
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        });

        let restored = restore_namespace_metric_totals(&mut steps);
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].resource_name, "orders-bus");
        assert_eq!(
            steps["value"]["monitorStepsInstanceArray"][0]["value"]["metricMonitor"]
                ["metricViewConfig"]["queryConfigs"][0]["metricQueryData"]["filterData"]
                ["aggegationType"],
            json!("Sum")
        );
        let md = namespace_metric_feed_markdown(&restored);
        assert!(md.contains("the namespace's total"));
        assert!(md.contains("Service Bus Namespace **orders-bus**"));
        assert!(md.contains("`azure_incomingmessages_total`"));
        assert!(restore_namespace_metric_totals(&mut steps).is_empty());
    }

    #[test]
    fn site_type_cycle_and_inversion_guards_detect_invalid_parents() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let mut types = HashMap::new();
        types.insert(
            a,
            SiteTypeNode {
                id: a,
                name: "A".to_string(),
                order: Some(1),
                is_unit_level: false,
                parent_id: Some(b),
            },
        );
        types.insert(
            b,
            SiteTypeNode {
                id: b,
                name: "B".to_string(),
                order: Some(2),
                is_unit_level: false,
                parent_id: None,
            },
        );
        assert!(would_create_site_type_cycle(&types, b, a));

        let c = Uuid::new_v4();
        let d = Uuid::new_v4();
        let mut t2 = HashMap::new();
        t2.insert(
            c,
            SiteTypeNode {
                id: c,
                name: "C".to_string(),
                order: Some(1),
                is_unit_level: false,
                parent_id: None,
            },
        );
        t2.insert(
            d,
            SiteTypeNode {
                id: d,
                name: "D".to_string(),
                order: Some(2),
                is_unit_level: false,
                parent_id: None,
            },
        );
        let s_parent = Uuid::new_v4();
        let s_child = Uuid::new_v4();
        let sites = vec![
            (s_parent, Some(c), None),
            (s_child, Some(d), Some(s_parent)),
        ];
        let map = HashMap::from([(s_parent, Some(c)), (s_child, Some(d))]);
        // Trying to make D the parent of C would invert existing site s_child(D) -> s_parent(C).
        assert!(existing_sites_would_invert(&t2, &sites, &map, c, d));
        assert!(!existing_sites_would_invert(&t2, &sites, &map, d, c));
    }
}
