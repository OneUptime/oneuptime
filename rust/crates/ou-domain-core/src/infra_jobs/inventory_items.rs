//! Seven kinds of records, each copied to an item of the asset inventory (Node's
//! `InventoryEntityRegistry`): network devices, cloud resources, serverless functions, web and
//! mobile apps, IoT devices, and Docker and Podman hosts.
//!
//! `TelemetryEntity:SyncInventoryEntities` copies them every fifteen minutes. A network device
//! that somebody asked to read again is copied as soon as it was ([`copy_refreshed_device`]).
//! An item is written only when its record says something new. Whether it is archived is
//! never copied: that is what a person decided about the item. The item of a record that is
//! gone goes with it, or is archived when somebody filled in custom fields on it.

use crate::network_device_facts::{network_device_attributes, RoleNames, DEVICE_VALUES};
use async_trait::async_trait;
use chrono::Utc;
use ou_db_ch::rollup::compute_entity_key;
use ou_model_hooks::js;
use ou_telemetry::entity_registry::coarse_last_seen_day;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// Node's name of the job.
pub const SYNC_INVENTORY_ENTITIES: &str = "TelemetryEntity:SyncInventoryEntities";

/// Records, or items, one statement reads (`INVENTORY_SYNC_PAGE_SIZE`).
const PAGE_SIZE: i64 = 1000;

/// The longest name of an item (`ColumnLength.ShortText`).
const MAX_NAME_LENGTH: usize = 100;

/// A kind of record that has items in the inventory (`InventorySourceSpec`).
struct Source {
    /// Its table, by whose name an item says what it is a copy of.
    table: &'static str,
    entity_type: &'static str,
    is_archivable: bool,
    /// What is read of a record `r`, each with the SQL that reads it.
    values: &'static [(&'static str, &'static str)],
}

const NETWORK_DEVICES: Source = Source {
    table: "NetworkDevice",
    entity_type: "network.device",
    is_archivable: true,
    values: &DEVICE_VALUES,
};

const HOST_VALUES: [(&str, &str); 3] = [
    ("host.name", r#"r."hostIdentifier""#),
    ("os.type", r#"r."osType""#),
    ("os.version", r#"r."osVersion""#),
];

/// `INVENTORY_SOURCES`. What is read of all but the network devices is what their items say.
const SOURCES: [Source; 7] = [
    NETWORK_DEVICES,
    Source {
        table: "CloudResource",
        entity_type: "cloud.resource",
        is_archivable: true,
        values: &[
            // A resource of an account has the provider's own id, an environment that telemetry
            // named has OneUptime's.
            (
                "cloud.resource.id",
                r#"CASE r."cloudResourceKind" WHEN 'resource' THEN r."providerResourceId" ELSE r."resourceIdentifier" END"#,
            ),
            (
                "cloud.resource.type",
                r#"CASE r."cloudResourceKind" WHEN 'resource' THEN r."cloudResourceType" END"#,
            ),
            ("cloud.provider", r#"r."cloudProvider""#),
            ("cloud.region", r#"r."cloudRegion""#),
            ("cloud.account.id", r#"r."cloudAccountId""#),
        ],
    },
    Source {
        table: "ServerlessFunction",
        entity_type: "serverless.function",
        is_archivable: true,
        values: &[
            ("faas.name", r#"r."functionIdentifier""#),
            ("cloud.provider", r#"r."cloudProvider""#),
            ("cloud.region", r#"r."cloudRegion""#),
            ("process.runtime.name", r#"r."runtimeName""#),
        ],
    },
    Source {
        table: "RumApplication",
        entity_type: "rum.application",
        is_archivable: true,
        values: &[
            ("rum.app.id", r#"r."appIdentifier""#),
            ("rum.client.type", r#"r."clientType""#),
            ("telemetry.sdk.language", r#"r."sdkLanguage""#),
        ],
    },
    Source {
        table: "IoTDevice",
        entity_type: "iot.device",
        is_archivable: false,
        values: &[
            ("device.id", r#"r."externalId""#),
            ("device.type", r#"r."deviceType""#),
            ("device.firmware.version", r#"r."firmwareVersion""#),
        ],
    },
    Source {
        table: "DockerHost",
        entity_type: "docker.host",
        is_archivable: true,
        values: &HOST_VALUES,
    },
    Source {
        table: "PodmanHost",
        entity_type: "podman.host",
        is_archivable: true,
        values: &HOST_VALUES,
    },
];

impl Source {
    /// A page of the records that are not archived, after the record `$1`, or the one `$2`.
    fn records_sql(&self) -> String {
        let values: Vec<String> = self
            .values
            .iter()
            .map(|(name, sql)| format!("'{name}', {sql}"))
            .collect();
        format!(
            r#"SELECT r."_id", r."projectId", r."name", jsonb_build_object({values}) AS "values"
               FROM "{table}" AS r
               WHERE r."deletedAt" IS NULL{unarchived}
                 AND ($1::uuid IS NULL OR r."_id" > $1) AND ($2::uuid IS NULL OR r."_id" = $2)
               ORDER BY r."_id" LIMIT $3"#,
            values = values.join(", "),
            table = self.table,
            unarchived = if self.is_archivable {
                r#" AND NOT r."isArchived""#
            } else {
                ""
            },
        )
    }

    /// A page of the kind's items after the item `$2`, and whether each one's record is there.
    /// An archived record is: its item stays as it is.
    fn items_sql(&self) -> String {
        format!(
            r#"SELECT i."_id", i."customFields", i."isArchived",
                      EXISTS (SELECT 1 FROM "{}" AS r
                              WHERE r."_id" = i."resourceId" AND r."deletedAt" IS NULL) AS "hasRecord"
               FROM "InventoryItem" AS i
               WHERE i."source" = 'inventory' AND i."entityType" = $1 AND i."deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR i."_id" > $2)
               ORDER BY i."_id" LIMIT $3"#,
            self.table
        )
    }
}

/// What one page of records, or of items, came to.
struct Page {
    /// Items written, archived or deleted.
    changed: u64,
    /// The record or item the next page starts after.
    next: Option<Uuid>,
}

/// Copies every record to its item, and takes away the items of records that are gone, until
/// `deadline`. Answers how many items it changed. A kind that fails is logged and tried again
/// in the next run, and does not keep the others from being copied (`syncAllInventorySources`).
pub async fn copy_records(pool: &PgPool, deadline: &JobDeadline) -> u64 {
    let mut changed = 0;
    for source in &SOURCES {
        if let Err(error) = copy_source(pool, source, deadline, &mut changed).await {
            tracing::error!(
                "The Inventory items of {} could not all be copied: {error}",
                source.table
            );
        }
    }
    changed
}

async fn copy_source(
    pool: &PgPool,
    source: &Source,
    deadline: &JobDeadline,
    changed: &mut u64,
) -> Result<(), sqlx::Error> {
    let mut after = None;
    while !deadline.has_passed() {
        let page = copy_page(pool, source, after, None).await?;
        *changed += page.changed;
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    while !deadline.has_passed() {
        let page = remove_orphans(pool, source, after).await?;
        *changed += page.changed;
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    Ok(())
}

/// Copies a network device that somebody asked to read again, now that it was read
/// (`mirrorInventoryRow`). A failure is only logged: the next run copies it all the same.
pub async fn copy_refreshed_device(pool: &PgPool, device_id: Uuid) {
    if let Err(error) = copy_page(pool, &NETWORK_DEVICES, None, Some(device_id)).await {
        tracing::error!(
            "Network device {device_id}: its Inventory item could not be copied after a refresh: {error}"
        );
    }
}

/// Copies the records after `after`, a page of them, or `only` one, to their items
/// (`mirrorRows`).
async fn copy_page(
    pool: &PgPool,
    source: &Source,
    after: Option<Uuid>,
    only: Option<Uuid>,
) -> Result<Page, sqlx::Error> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(source.records_sql()))
        .bind(after)
        .bind(only)
        .bind(PAGE_SIZE)
        .fetch_all(pool)
        .await?;
    let mut ids: Vec<Uuid> = Vec::with_capacity(rows.len());
    let mut projects: Vec<Uuid> = Vec::with_capacity(rows.len());
    let mut keys = Vec::with_capacity(rows.len());
    let mut names = Vec::with_capacity(rows.len());
    let mut values: Vec<Map<String, Value>> = Vec::with_capacity(rows.len());
    for row in &rows {
        let id: Uuid = row.try_get("_id")?;
        let project_id: Uuid = row.try_get("projectId")?;
        let name: Option<String> = row.try_get("name")?;
        let name = name
            .as_deref()
            .map(js::trim)
            .filter(|name| !name.is_empty());
        let id_text = id.to_string();
        names.push(js::slice(name.unwrap_or(&id_text), MAX_NAME_LENGTH).to_string());
        keys.push(compute_entity_key(
            &project_id.to_string(),
            source.entity_type,
            &BTreeMap::from([("oneuptime.resource.id", id_text.as_str())]),
        ));
        ids.push(id);
        projects.push(project_id);
        let sqlx::types::Json(read) = row.try_get("values")?;
        values.push(read);
    }
    let attributes: Vec<Value> = if source.table == NETWORK_DEVICES.table {
        let roles = role_names(pool, &projects).await?;
        let none = RoleNames::new();
        values
            .iter()
            .zip(&projects)
            .map(|(device, project)| {
                network_device_attributes(device, roles.get(project).unwrap_or(&none)).into()
            })
            .collect()
    } else {
        values.into_iter().map(|read| said(read).into()).collect()
    };
    let now = Utc::now();
    let written = sqlx::query(
        r#"INSERT INTO "InventoryItem" (
               "version", "projectId", "entityType", "entityKey", "displayName",
               "identifyingAttributes", "descriptiveAttributes", "source", "resourceType",
               "resourceId", "firstSeenAt", "lastSeenAt", "coarseLastSeenAt", "createdByActorType"
           )
           SELECT 1, n."projectId", $1, n."entityKey", n."name",
                  jsonb_build_object('oneuptime.resource.id', n."id"::text), n."attributes",
                  'inventory', $2, n."id", $3, $3, $4, 'System'
           FROM UNNEST($5::uuid[], $6::uuid[], $7::text[], $8::text[], $9::jsonb[])
                AS n("id", "projectId", "entityKey", "name", "attributes")
           ON CONFLICT ("projectId", "entityType", "entityKey") DO UPDATE
           SET "displayName" = EXCLUDED."displayName",
               "descriptiveAttributes" = EXCLUDED."descriptiveAttributes",
               "resourceType" = EXCLUDED."resourceType",
               "resourceId" = EXCLUDED."resourceId",
               "deletedAt" = NULL,
               "updatedAt" = EXCLUDED."firstSeenAt"
           WHERE "InventoryItem"."deletedAt" IS NOT NULL
              OR ("InventoryItem"."displayName", "InventoryItem"."resourceType",
                  "InventoryItem"."resourceId",
                  COALESCE("InventoryItem"."descriptiveAttributes", '{}'))
                 IS DISTINCT FROM
                 (EXCLUDED."displayName", EXCLUDED."resourceType", EXCLUDED."resourceId",
                  EXCLUDED."descriptiveAttributes")"#,
    )
    .bind(source.entity_type)
    .bind(source.table)
    .bind(now)
    .bind(coarse_last_seen_day(now))
    .bind(&ids)
    .bind(&projects)
    .bind(&keys)
    .bind(&names)
    .bind(&attributes)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(Page {
        changed: written,
        next: next_after(&ids),
    })
}

/// The last of a full page, after which the next one starts.
fn next_after(page: &[Uuid]) -> Option<Uuid> {
    let is_full = i64::try_from(page.len()).is_ok_and(|read| read >= PAGE_SIZE);
    page.last().copied().filter(|_| is_full)
}

/// What a record says, without what it leaves empty (`compactAttributes`).
fn said(values: Map<String, Value>) -> Map<String, Value> {
    values
        .into_iter()
        .filter_map(|(key, value)| {
            let text = js::trim(value.as_str()?);
            (!text.is_empty()).then(|| (key, Value::from(text)))
        })
        .collect()
}

/// What each of the projects calls its device roles (`loadDeviceRolesForDevices`).
async fn role_names(
    pool: &PgPool,
    projects: &[Uuid],
) -> Result<HashMap<Uuid, RoleNames>, sqlx::Error> {
    let rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        r#"SELECT "projectId", "key", "name" FROM "NetworkDeviceRole"
           WHERE "projectId" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(projects)
    .fetch_all(pool)
    .await?;
    let mut names: HashMap<Uuid, RoleNames> = HashMap::new();
    for (project, key, name) in rows {
        names
            .entry(project)
            .or_default()
            .insert(js::trim(&key).to_lowercase(), name);
    }
    Ok(names)
}

/// Takes away the items after `after`, a page of them, whose record is gone (`removeOrphans`).
/// One with custom fields is archived: nothing brings back what people wrote there.
async fn remove_orphans(
    pool: &PgPool,
    source: &Source,
    after: Option<Uuid>,
) -> Result<Page, sqlx::Error> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(source.items_sql()))
        .bind(source.entity_type)
        .bind(after)
        .bind(PAGE_SIZE)
        .fetch_all(pool)
        .await?;
    let mut read: Vec<Uuid> = Vec::with_capacity(rows.len());
    let mut to_archive: Vec<Uuid> = Vec::new();
    let mut to_delete: Vec<Uuid> = Vec::new();
    for row in &rows {
        let id: Uuid = row.try_get("_id")?;
        read.push(id);
        if row.try_get("hasRecord")? {
            continue;
        }
        let custom_fields: Option<Value> = row.try_get("customFields")?;
        if !custom_fields.as_ref().is_some_and(has_values) {
            to_delete.push(id);
        } else if !row.try_get::<bool, _>("isArchived")? {
            to_archive.push(id);
        }
    }
    let mut changed = 0;
    if !to_archive.is_empty() {
        changed += sqlx::query(
            r#"UPDATE "InventoryItem"
               SET "isArchived" = TRUE, "archivedAt" = now(), "updatedAt" = now()
               WHERE "_id" = ANY($1) AND "source" = 'inventory'"#,
        )
        .bind(&to_archive)
        .execute(pool)
        .await?
        .rows_affected();
    }
    if !to_delete.is_empty() {
        let deleted: i64 = sqlx::query_scalar(
            r#"WITH gone AS (
                   DELETE FROM "InventoryItem" WHERE "_id" = ANY($1) AND "source" = 'inventory'
                   RETURNING "projectId", "entityKey"
               ), unlinked AS (
                   DELETE FROM "InventoryItemRelationship" AS l USING gone
                   WHERE l."projectId" = gone."projectId"
                     AND (l."fromEntityKey" = gone."entityKey" OR l."toEntityKey" = gone."entityKey")
               )
               SELECT count(*) FROM gone"#,
        )
        .bind(&to_delete)
        .fetch_one(pool)
        .await?;
        changed += deleted.unsigned_abs();
    }
    Ok(Page {
        changed,
        next: next_after(&read),
    })
}

/// Whether any custom field is filled in (`hasCustomFieldValues`).
fn has_values(custom_fields: &Value) -> bool {
    custom_fields.as_object().is_some_and(|fields| {
        fields.values().any(|value| match value {
            Value::Null => false,
            Value::String(text) => !text.is_empty(),
            Value::Array(items) => !items.is_empty(),
            _ => true,
        })
    })
}

/// Puts `TelemetryEntity:SyncInventoryEntities` on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        SYNC_INVENTORY_ENTITIES,
        Arc::new(SyncInventoryEntities { deps: deps.clone() }),
    );
}

/// Runs `TelemetryEntity:SyncInventoryEntities` ([`copy_records`]).
#[derive(Debug)]
struct SyncInventoryEntities {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for SyncInventoryEntities {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let changed = copy_records(&self.deps.pool, &ctx.deadline).await;
        Ok(JobExecutionResult {
            records_processed: changed,
            summary: format!("Inventory: {changed} items written, archived or deleted."),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_custom_field_somebody_filled_in_is_a_value() {
        for filled in [
            json!({ "tag": "SW-99" }),
            json!({ "n": 0 }),
            json!({ "b": false }),
            json!({ "l": ["a"], "x": null }),
        ] {
            assert!(has_values(&filled), "{filled}");
        }
        for empty in [
            json!({}),
            json!({ "tag": "" }),
            json!({ "tag": null, "l": [] }),
            json!("SW-99"),
            Value::Null,
        ] {
            assert!(!has_values(&empty), "{empty}");
        }
    }
}
