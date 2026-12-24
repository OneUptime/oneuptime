//! Seven kinds of records, each copied to an item of the asset inventory (Node's
//! `InventoryEntityRegistry`): network devices, cloud resources, serverless functions, web and
//! mobile apps, IoT devices, and Docker and Podman hosts.
//!
//! `TelemetryEntity:SyncInventoryEntities` copies them every fifteen minutes. When a run's time
//! is up before it is through, the next one goes on from there. A network device that somebody
//! asked to read again is copied as soon as it was ([`copy_refreshed_device`]).
//! An item is written only when its record says something new. Whether it is archived is
//! never copied: that is what a person decided about the item. The item of a record that is
//! gone goes with it. One on which somebody filled in custom fields is archived instead, once:
//! it names no record any more, and whether it stays archived is up to people again.

use crate::network_device_facts::{network_device_attributes, RoleNames, DEVICE_VALUES};
use async_trait::async_trait;
use chrono::Utc;
use ou_cache::CacheBackend;
use ou_db_ch::rollup::compute_entity_key;
use ou_model_hooks::js;
use ou_telemetry::entity_registry::coarse_last_seen_day;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::rotation::{read_cursor, RotationRun};
use ou_workers::ExecutorDeps;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// Node's name of the job.
pub const SYNC_INVENTORY_ENTITIES: &str = "TelemetryEntity:SyncInventoryEntities";

/// Records, or items, one statement reads (`INVENTORY_SYNC_PAGE_SIZE`).
const PAGE_SIZE: usize = 1000;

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
static SOURCES: [Source; 7] = [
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
    /// Records that are not archived: a page of those after `id` (`>`), or that one (`=`).
    async fn records(
        &self,
        pool: &PgPool,
        compared: &str,
        id: Uuid,
    ) -> Result<Vec<PgRow>, sqlx::Error> {
        let values: Vec<String> = self
            .values
            .iter()
            .map(|(name, sql)| format!("'{name}', {sql}"))
            .collect();
        let sql = format!(
            r#"SELECT r."_id", r."projectId", r."name", jsonb_build_object({values}) AS "values"
               FROM "{table}" AS r
               WHERE r."deletedAt" IS NULL{unarchived} AND r."_id" {compared} $1
               ORDER BY r."_id" LIMIT {PAGE_SIZE}"#,
            values = values.join(", "),
            table = self.table,
            unarchived = if self.is_archivable {
                r#" AND NOT r."isArchived""#
            } else {
                ""
            },
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_all(pool)
            .await
    }

    /// A page of the kind's items after the item `after`, whether each one names a record, and
    /// whether that is there. An archived record is: its item stays as it is.
    async fn items(&self, pool: &PgPool, after: Uuid) -> Result<Vec<PgRow>, sqlx::Error> {
        let sql = format!(
            r#"SELECT i."_id", i."customFields", i."resourceId" IS NOT NULL AS "namesRecord",
                      EXISTS (SELECT 1 FROM "{}" AS r
                              WHERE r."_id" = i."resourceId" AND r."deletedAt" IS NULL) AS "hasRecord"
               FROM "InventoryItem" AS i
               WHERE i."source" = 'inventory' AND i."entityType" = $1 AND i."deletedAt" IS NULL
                 AND i."_id" > $2
               ORDER BY i."_id" LIMIT {PAGE_SIZE}"#,
            self.table
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(self.entity_type)
            .bind(after)
            .fetch_all(pool)
            .await
    }
}

/// Where a page starts: among a kind's records or its items, and after which of them. A run
/// keeps it for the run after it (`InventoryMirrorCursor`).
#[derive(Clone, Copy)]
struct Place {
    source: &'static Source,
    /// Whether the page is one of items, to take away those whose record is gone, and not one
    /// of records, to copy them.
    is_of_items: bool,
    /// The last one of the page before; the nil id before the first page.
    after: Uuid,
}

impl Place {
    fn start_of(source: &'static Source) -> Self {
        Self {
            source,
            is_of_items: false,
            after: Uuid::nil(),
        }
    }

    /// The place a run kept, if its kind is still copied.
    fn read(kept: &str) -> Option<Self> {
        let (table, page) = kept.split_once('/')?;
        let (rows, after) = page.split_once('/')?;
        Some(Self {
            source: SOURCES.iter().find(|source| source.table == table)?,
            is_of_items: rows == "items",
            after: after.parse().ok()?,
        })
    }

    /// The next page: after `last` when that ended a full one, else of the kind's items, else
    /// of the next kind.
    fn next(self, last: Option<Uuid>) -> Option<Self> {
        if let Some(after) = last {
            Some(Self { after, ..self })
        } else if self.is_of_items {
            self.next_kind()
        } else {
            Some(Self {
                is_of_items: true,
                ..Self::start_of(self.source)
            })
        }
    }

    fn next_kind(self) -> Option<Self> {
        let mut kinds = SOURCES
            .iter()
            .skip_while(|source| source.table != self.source.table);
        kinds.nth(1).map(Self::start_of)
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rows = if self.is_of_items { "items" } else { "records" };
        write!(f, "{}/{rows}/{}", self.source.table, self.after)
    }
}

/// One run of the job.
struct Run<'a> {
    pool: &'a PgPool,
    deadline: &'a JobDeadline,
    pages: RotationRun<'a>,
    /// Items written, archived or deleted.
    changed: u64,
}

/// Copies every record to its item, and takes away the items of records that are gone, from
/// where the last run's time was up until `deadline`. Answers how many items it changed. A kind
/// that fails is logged and tried again in a later run, and does not keep the others from being
/// copied (`syncAllInventorySources`).
pub async fn copy_records(pool: &PgPool, cache: &dyn CacheBackend, deadline: &JobDeadline) -> u64 {
    let kept = read_cursor(cache, SYNC_INVENTORY_ENTITIES).await;
    let mut place = kept
        .and_then(|kept| Place::read(&kept))
        .or_else(|| SOURCES.first().map(Place::start_of));
    let mut run = Run {
        pool,
        deadline,
        pages: RotationRun::new(cache, SYNC_INVENTORY_ENTITIES),
        changed: 0,
    };
    while let Some(at) = place {
        place = match run.page(at).await {
            Ok(next) => next,
            Err(error) => {
                tracing::error!(
                    "The Inventory items of {} could not all be copied: {error}",
                    at.source.table
                );
                let next = at.next_kind();
                run.goes_on_at(next).await;
                next
            }
        };
        if run.pages.stopped_at_deadline {
            tracing::warn!(
                "{SYNC_INVENTORY_ENTITIES}: its time was up at {}; its next run goes on from there.",
                at.source.table
            );
            break;
        }
    }
    run.changed
}

impl Run<'_> {
    /// Works through the page at `place`, and answers where the next one starts. The run's
    /// place moves on before the page is written, so that one that ends the worker is passed
    /// over by the next run, not tried first for ever.
    async fn page(&mut self, place: Place) -> Result<Option<Place>, sqlx::Error> {
        let source = place.source;
        let rows = if place.is_of_items {
            source.items(self.pool, place.after).await?
        } else {
            source.records(self.pool, ">", place.after).await?
        };
        let last = match rows.last() {
            Some(last) if rows.len() == PAGE_SIZE => Some(last.try_get("_id")?),
            _ => None,
        };
        let next = place.next(last);
        if self.goes_on_at(next).await {
            self.changed += if place.is_of_items {
                remove_orphans(self.pool, &rows).await?
            } else {
                copy(self.pool, source, &rows).await?
            };
        }
        Ok(next)
    }

    /// Keeps `next` for the next run, or after the last page that it starts with the first
    /// kind. False once the time is up.
    async fn goes_on_at(&mut self, next: Option<Place>) -> bool {
        let kept = next.map(|place| place.to_string()).unwrap_or_default();
        self.pages.begin(&kept, self.deadline).await
    }
}

/// Copies a network device that somebody asked to read again, now that it was read
/// (`mirrorInventoryRow`). A failure is only logged: the next run copies it all the same.
pub async fn copy_refreshed_device(pool: &PgPool, device_id: Uuid) {
    let copied = async {
        let device = NETWORK_DEVICES.records(pool, "=", device_id).await?;
        copy(pool, &NETWORK_DEVICES, &device).await
    };
    if let Err(error) = copied.await {
        tracing::error!(
            "Network device {device_id}: its Inventory item could not be copied after a refresh: {error}"
        );
    }
}

/// Copies records to their items, and answers how many it wrote (`writeProjections`).
async fn copy(pool: &PgPool, source: &Source, rows: &[PgRow]) -> Result<u64, sqlx::Error> {
    let mut ids: Vec<Uuid> = Vec::with_capacity(rows.len());
    let mut projects: Vec<Uuid> = Vec::with_capacity(rows.len());
    let mut keys = Vec::with_capacity(rows.len());
    let mut names = Vec::with_capacity(rows.len());
    let mut values: Vec<Map<String, Value>> = Vec::with_capacity(rows.len());
    for row in rows {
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
    // An item that says it all already is left alone, not even locked: most are, in every run.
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
                LEFT JOIN "InventoryItem" AS i
                  ON i."projectId" = n."projectId" AND i."entityType" = $1
                     AND i."entityKey" = n."entityKey" AND i."deletedAt" IS NULL
           WHERE (i."displayName", i."resourceType", i."resourceId",
                  COALESCE(i."descriptiveAttributes", '{}'))
                 IS DISTINCT FROM (n."name", $2, n."id", n."attributes")
           ON CONFLICT ("projectId", "entityType", "entityKey") DO UPDATE
           SET "displayName" = EXCLUDED."displayName",
               "descriptiveAttributes" = EXCLUDED."descriptiveAttributes",
               "resourceType" = EXCLUDED."resourceType",
               "resourceId" = EXCLUDED."resourceId",
               "deletedAt" = NULL,
               "updatedAt" = EXCLUDED."firstSeenAt""#,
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
    .await?;
    Ok(written.rows_affected())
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

/// Takes away those of the items whose record is gone (`writeOrphans`). One with custom fields
/// is archived, as nothing brings back what people wrote there, and names the record no more. One
/// that names none was archived for that before: it is left as people want it, in the list or not.
async fn remove_orphans(pool: &PgPool, rows: &[PgRow]) -> Result<u64, sqlx::Error> {
    let mut to_let_go: Vec<Uuid> = Vec::new();
    let mut to_delete: Vec<Uuid> = Vec::new();
    for row in rows {
        if row.try_get("hasRecord")? {
            continue;
        }
        let id: Uuid = row.try_get("_id")?;
        let custom_fields: Option<Value> = row.try_get("customFields")?;
        if !custom_fields.as_ref().is_some_and(has_values) {
            to_delete.push(id);
        } else if row.try_get("namesRecord")? {
            to_let_go.push(id);
        }
    }
    let mut changed = 0;
    if !to_let_go.is_empty() {
        changed += sqlx::query(
            r#"UPDATE "InventoryItem"
               SET "resourceType" = NULL, "resourceId" = NULL, "isArchived" = TRUE,
                   "archivedAt" = CASE WHEN "isArchived" THEN "archivedAt" ELSE now() END,
                   "updatedAt" = now()
               WHERE "_id" = ANY($1) AND "source" = 'inventory'"#,
        )
        .bind(&to_let_go)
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
    Ok(changed)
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
        let changed = copy_records(&self.deps.pool, self.deps.cache.as_ref(), &ctx.deadline).await;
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
    fn a_place_is_read_as_a_run_kept_it() {
        let after = Uuid::from_u128(7);
        for kept in [
            format!("CloudResource/records/{after}"),
            format!("PodmanHost/items/{}", Uuid::nil()),
        ] {
            let read = Place::read(&kept).map(|place| place.to_string());
            assert_eq!(read, Some(kept));
        }
        let gone = format!("Toaster/records/{after}");
        for other in ["", "CloudResource", "CloudResource/items/7", &gone] {
            assert!(Place::read(other).is_none(), "{other}");
        }
    }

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
