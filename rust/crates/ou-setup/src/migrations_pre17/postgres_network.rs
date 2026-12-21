//! Rust ports of the 5 Wave 4 pre-`17.0.0` PostgreSQL data migrations covering
//! network devices, site types, site type parents, device roles, and
//! monitoring methods:
//!
//! - `MoveNetworkDeviceMonitorCollectionToDevices`
//! - `BackfillNetworkSiteTypes`
//! - `BackfillNetworkDeviceRoles`
//! - `BackfillNetworkSiteTypeParents`
//! - `NormalizeNetworkDeviceMonitoringMethod`

use crate::error_text;
use ou_db_pg::Slug;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

const LARGE_PAGE_SIZE: i64 = 1000;
const SITE_PAGE_SIZE: i64 = 10_000;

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
pub(super) async fn move_network_device_monitor_collection_to_devices(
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
pub(super) async fn backfill_network_site_types(pool: &PgPool) -> Result<(), String> {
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
pub(super) async fn backfill_network_site_type_parents(pool: &PgPool) -> Result<(), String> {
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
pub(super) async fn backfill_network_device_roles(pool: &PgPool) -> Result<(), String> {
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
pub(super) async fn normalize_network_device_monitoring_method(
    pool: &PgPool,
) -> Result<(), String> {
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
