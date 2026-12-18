//! The resources a connection holds, kept in step with what its reads find (Node's
//! `CloudConnectionResourceSync.sync`, and `CloudResourceService`'s
//! `findOrCreateMonitoredResource` and `recordMonitoredResourceSighting`).
//!
//! Every resource a read sees becomes a Cloud Resource - the same row the metrics ingest files
//! that resource's metrics under, by the identity [`super::monitored`] gives it - and is linked
//! to the connection (`CloudResource.cloudConnectionId`):
//!
//! - a new one is created before its metrics are written, under the name the cloud gives it
//!   (an EC2 instance's Name tag) rather than its id, through the records' service, so the
//!   label and owner rules and its feed line run; a row that exists keeps its name;
//! - a row is linked only while no other connection holds it: two connections reading one
//!   account do not take its rows from each other;
//! - a resource an account listed in full no longer has is archived the way the silence sweep
//!   archives one; resources found only from their metrics (AWS) never are here;
//! - a resource whose metrics a read wrote is seen: its row's `lastSeenAt` and what the cloud
//!   says of it are kept, as the metrics ingest kept them in Node when the metrics landed.
//!
//! One read adds [`MAX_NEW_RESOURCES_PER_READ`] at most, and says it has more - the next read
//! comes within a minute - only while that limit stopped it and it added some. New rows are
//! created while the project holds fewer live resources than its budget
//! (`CLOUD_RESOURCE_AUTO_CREATE_BUDGET`).

use super::aws_read::DiscoveredResource;
use super::monitored::{self, CloudMonitoredResource};
use crate::cloud_budgets::words::locale_order;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// New rows one read creates at most (`MAX_NEW_RESOURCES_PER_READ`).
pub const MAX_NEW_RESOURCES_PER_READ: usize = 500;
/// A connection's live rows read at a time (`LINKED_ROWS_PER_PAGE`).
const LINKED_ROWS_PER_PAGE: i64 = 2000;
/// Identifiers looked up in one statement (`IDENTIFIERS_PER_LOOKUP`).
const IDENTIFIERS_PER_LOOKUP: usize = 1000;
/// How many types and Regions a read's summary names (`CLOUD_CONNECTION_SUMMARY_TOP`).
const SUMMARY_TOP: usize = 12;
/// A short text column's width (`SHORT_TEXT_MAX_LENGTH`).
const SHORT_TEXT_MAX_LENGTH: usize = 100;
/// The live resources a project holds before discovery stops creating more, when the server
/// sets no other (`DEFAULT_MONITORED_RESOURCE_AUTO_CREATE_BUDGET`).
pub const DEFAULT_AUTO_CREATE_BUDGET: i64 = 5000;

/// What a read says when the project's budget refused its new resources
/// (`getResourceBudgetWarning`).
pub fn resource_budget_warning(budget: i64) -> String {
    if budget <= 0 {
        return "New cloud resources are not added: resource discovery is turned off (CLOUD_RESOURCE_AUTO_CREATE_BUDGET is 0).".to_string();
    }
    format!(
        "New cloud resources are not added: the project holds its budget of {budget} live resources (CLOUD_RESOURCE_AUTO_CREATE_BUDGET). They are added once some are archived."
    )
}

/// A row as a read knows it: what and where the resource is (`HeldRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldRow {
    /// Its id.
    pub id: Uuid,
    /// Its identifier: the provider and a hash of its identity.
    pub resource_identifier: String,
    /// Its provider id.
    pub provider_resource_id: String,
    /// Its type.
    pub cloud_resource_type: String,
    /// Its name.
    pub name: String,
    /// Its Region.
    pub cloud_region: String,
    /// Its account.
    pub cloud_account_id: String,
    /// Whether it is archived.
    pub is_archived: bool,
}

/// A row of the project with an identifier a read found, and who holds it.
#[derive(Debug, Clone)]
struct ExistingRow {
    id: Uuid,
    connection_id: Option<Uuid>,
}

/// What the connection holds after a read (`CloudConnectionSyncResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncResult {
    /// Live resources it holds.
    pub resource_count: i64,
    /// Of which, per type, the most first.
    pub resource_types: Vec<(String, i64)>,
    /// And per Region.
    pub regions: Vec<(String, i64)>,
    /// Rows this read linked: rows no connection held, and new ones.
    pub new_resources: u64,
    /// Rows it archived.
    pub archived_resources: u64,
    /// It found more than one read adds, and added some: the next read adds the rest.
    pub has_more: bool,
    /// The project's budget refused new resources.
    pub budget_reached: bool,
}

impl SyncResult {
    /// `resourceTypes` as a read's summary writes it.
    pub fn resource_types_json(&self) -> Value {
        Value::Array(
            self.resource_types
                .iter()
                .map(|(resource_type, count)| json!({ "type": resource_type, "count": count }))
                .collect(),
        )
    }

    /// `regions` as a read's summary writes it.
    pub fn regions_json(&self) -> Value {
        Value::Array(
            self.regions
                .iter()
                .map(|(region, count)| json!({ "region": region, "count": count }))
                .collect(),
        )
    }
}

/// What the sync writes with: the pool, and the records' service the rows are created through.
#[derive(Debug, Clone, Copy)]
pub struct SyncStore<'a> {
    /// The primary database.
    pub pool: &'a PgPool,
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// The live resources a project holds before discovery stops creating more.
    pub auto_create_budget: i64,
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Internal(error.to_string())
}

/// Every live resource row linked to the connection, a page at a time by id (`loadHeld`).
pub async fn load_held(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<Vec<HeldRow>, DbError> {
    let mut held = Vec::new();
    let mut after: Option<Uuid> = None;
    loop {
        let rows = sqlx::query(
            r#"SELECT "_id", COALESCE("resourceIdentifier", '') AS "resourceIdentifier",
                      COALESCE("providerResourceId", '') AS "providerResourceId",
                      COALESCE("cloudResourceType", '') AS "cloudResourceType",
                      COALESCE("name", '') AS "name",
                      COALESCE("cloudRegion", '') AS "cloudRegion",
                      COALESCE("cloudAccountId", '') AS "cloudAccountId",
                      COALESCE("isArchived", FALSE) AS "isArchived"
               FROM "CloudResource"
               WHERE "projectId" = $1
                 AND "cloudConnectionId" = $2
                 AND "cloudResourceKind" = 'resource'
                 AND "isArchived" = FALSE
                 AND "deletedAt" IS NULL
                 AND ($3::uuid IS NULL OR "_id" > $3)
               ORDER BY "_id" ASC
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(connection_id)
        .bind(after)
        .bind(LINKED_ROWS_PER_PAGE)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        let count = rows.len();
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(failed)?;
            after = Some(id);
            held.push(HeldRow {
                id,
                resource_identifier: row.try_get("resourceIdentifier").map_err(failed)?,
                provider_resource_id: row.try_get("providerResourceId").map_err(failed)?,
                cloud_resource_type: row.try_get("cloudResourceType").map_err(failed)?,
                name: row.try_get("name").map_err(failed)?,
                cloud_region: row.try_get("cloudRegion").map_err(failed)?,
                cloud_account_id: row.try_get("cloudAccountId").map_err(failed)?,
                is_archived: row.try_get("isArchived").map_err(failed)?,
            });
        }
        if (count as i64) < LINKED_ROWS_PER_PAGE {
            return Ok(held);
        }
    }
}

/// The rows of the project, not deleted, with these identifiers - whichever connection holds
/// them, or none - keyed by the identifier, lower-cased (`findExisting`).
async fn find_existing(
    pool: &PgPool,
    project_id: Uuid,
    identifiers: &[String],
) -> Result<HashMap<String, ExistingRow>, DbError> {
    let mut existing = HashMap::new();
    for chunk in identifiers.chunks(IDENTIFIERS_PER_LOOKUP) {
        let rows = sqlx::query(
            r#"SELECT "_id", "resourceIdentifier", "cloudConnectionId"
               FROM "CloudResource"
               WHERE "projectId" = $1
                 AND "resourceIdentifier" = ANY($2::text[])
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(chunk)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        for row in rows {
            let identifier: Option<String> = row.try_get("resourceIdentifier").map_err(failed)?;
            existing.insert(
                identifier.unwrap_or_default().to_lowercase(),
                ExistingRow {
                    id: row.try_get("_id").map_err(failed)?,
                    connection_id: row.try_get("cloudConnectionId").map_err(failed)?,
                },
            );
        }
    }
    Ok(existing)
}

/// The project's live resources (`countLiveMonitoredResources`).
async fn count_live(pool: &PgPool, project_id: Uuid) -> Result<i64, DbError> {
    sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "CloudResource"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = FALSE
             AND "cloudResourceKind" = 'resource'"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .map_err(failed)
}

/// The first candidate no row of the project is named, whatever its case (`findFreeName`).
async fn free_name(
    pool: &PgPool,
    project_id: Uuid,
    candidates: &[String],
) -> Result<Option<String>, DbError> {
    for candidate in candidates {
        let taken: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "CloudResource"
                              WHERE "projectId" = $1 AND LOWER("name") = LOWER($2)
                                AND "deletedAt" IS NULL)"#,
        )
        .bind(project_id)
        .bind(candidate)
        .fetch_one(pool)
        .await
        .map_err(failed)?;
        if !taken {
            return Ok(Some(candidate.clone()));
        }
    }
    Ok(None)
}

fn truncate(value: &str) -> String {
    ou_model_hooks::js::slice(value, SHORT_TEXT_MAX_LENGTH).to_string()
}

/// What a resource's row records about it besides its liveness (`getMonitoredResourceColumns`).
fn resource_columns(resource: &CloudMonitoredResource) -> Map<String, Value> {
    let mut columns = Map::new();
    columns.insert("cloudProvider".to_string(), json!(resource.provider));
    columns.insert(
        "cloudResourceType".to_string(),
        json!(truncate(&resource.resource_type)),
    );
    columns.insert(
        "providerResourceId".to_string(),
        json!(resource.provider_resource_id),
    );
    columns.insert(
        "telemetryAttributes".to_string(),
        json!(resource.telemetry_attributes),
    );
    if !resource.region.is_empty() {
        columns.insert("cloudRegion".to_string(), json!(truncate(&resource.region)));
    }
    if !resource.account_id.is_empty() {
        columns.insert(
            "cloudAccountId".to_string(),
            json!(truncate(&resource.account_id)),
        );
    }
    if !resource.resource_group.is_empty() {
        columns.insert(
            "cloudResourceGroup".to_string(),
            json!(truncate(&resource.resource_group)),
        );
    }
    columns
}

/// What creating a resource's row came to.
enum Created {
    /// Its row, made now or by another writer first.
    Row(Uuid),
    /// The project's budget is spent.
    OverBudget,
}

/// A row for `resource`, found by its identity or created as OneUptime through the records'
/// service under the first free name (`findOrCreateMonitoredResource`). Of two inserts at
/// once the unique identifier lets one win, and the other reads its row.
async fn find_or_create(
    store: &SyncStore<'_>,
    project_id: Uuid,
    resource: &CloudMonitoredResource,
    live: &mut i64,
) -> Result<Created, DbError> {
    let identifier = monitored::identifier_of(resource);
    let lookup = [identifier.clone()];
    if let Some(row) = find_existing(store.pool, project_id, &lookup)
        .await?
        .remove(&identifier.to_lowercase())
    {
        return Ok(Created::Row(row.id));
    }
    if store.auto_create_budget <= 0 || *live >= store.auto_create_budget {
        return Ok(Created::OverBudget);
    }
    let candidates = monitored::name_candidates(resource);
    let unique = candidates
        .last()
        .cloned()
        .unwrap_or_else(|| identifier.clone());
    let name = free_name(store.pool, project_id, &candidates)
        .await?
        .unwrap_or_else(|| unique.clone());
    let table = find_table("CloudResource")
        .ok_or_else(|| DbError::Internal("CloudResource is not a table.".to_string()))?;
    let props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        ..InteractionProps::root()
    };
    let row_of = |name: &str| {
        let mut row = resource_columns(resource);
        row.insert("projectId".to_string(), json!(project_id.to_string()));
        row.insert("name".to_string(), json!(name));
        row.insert("resourceIdentifier".to_string(), json!(identifier));
        row.insert("cloudResourceKind".to_string(), json!("resource"));
        row.insert("otelCollectorStatus".to_string(), json!("connected"));
        row.insert(
            "lastSeenAt".to_string(),
            json!(chrono::Utc::now().to_rfc3339()),
        );
        row
    };
    let created = match store
        .service
        .create(table, row_of(&name), &props, vec![])
        .await
    {
        Ok(created) => created,
        Err(error) => {
            if let Some(winner) = find_existing(store.pool, project_id, &lookup)
                .await?
                .remove(&identifier.to_lowercase())
            {
                return Ok(Created::Row(winner.id));
            }
            // Only a name another writer took meanwhile is retried, under the one that cannot
            // clash.
            if unique == name || !matches!(error, DbError::NameTaken { .. }) {
                return Err(error);
            }
            store
                .service
                .create(table, row_of(&unique), &props, vec![])
                .await?
        }
    };
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| DbError::Internal("A cloud resource was created with no id.".to_string()))?;
    *live += 1;
    Ok(Created::Row(id))
}

/// Links rows no connection holds to this one; how many it took (`link`).
async fn link(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    ids: &[Uuid],
) -> Result<u64, DbError> {
    if ids.is_empty() {
        return Ok(0);
    }
    sqlx::query(
        r#"UPDATE "CloudResource" SET "cloudConnectionId" = $1
           WHERE "projectId" = $2 AND "_id" = ANY($3::uuid[])
             AND "cloudConnectionId" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(ids)
    .execute(pool)
    .await
    .map(|done| done.rows_affected())
    .map_err(failed)
}

/// Archives rows gone from the cloud, the way the silence sweep does; how many (`archive`).
async fn archive(pool: &PgPool, project_id: Uuid, ids: &[Uuid]) -> Result<u64, DbError> {
    if ids.is_empty() {
        return Ok(0);
    }
    sqlx::query(
        r#"UPDATE "CloudResource"
           SET "isArchived" = TRUE, "archivedAt" = now(), "autoArchivedAt" = now(),
               "archivedByUserId" = NULL, "otelCollectorStatus" = 'disconnected',
               "healthSeverity" = NULL, "updatedAt" = CURRENT_TIMESTAMP
           WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[])
             AND "isArchived" = FALSE AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(ids)
    .execute(pool)
    .await
    .map(|done| done.rows_affected())
    .map_err(failed)
}

/// The resources whose metrics a read wrote are seen, as the metrics ingest records a
/// resource its datapoints name (`recordMonitoredResourceSighting`): `lastSeenAt` and the
/// status always, and what the cloud says of it - but its name, which a person may have
/// changed, and a stand-in for its provider id where the row holds the provider's own.
async fn record_sightings(
    pool: &PgPool,
    project_id: Uuid,
    resources: &[&CloudMonitoredResource],
) -> Result<(), DbError> {
    if resources.is_empty() {
        return Ok(());
    }
    let mut identifiers = Vec::new();
    let mut types = Vec::new();
    let mut provider_ids = Vec::new();
    let mut own_ids = Vec::new();
    let mut attributes = Vec::new();
    let mut regions = Vec::new();
    let mut accounts = Vec::new();
    for resource in resources {
        identifiers.push(monitored::identifier_of(resource));
        types.push(truncate(&resource.resource_type));
        provider_ids.push(resource.provider_resource_id.clone());
        own_ids.push(monitored::is_provider_own_id(
            &resource.provider,
            &resource.provider_resource_id,
        ));
        attributes.push(json!(resource.telemetry_attributes).to_string());
        regions.push(truncate(&resource.region));
        accounts.push(truncate(&resource.account_id));
    }
    sqlx::query(
        r#"UPDATE "CloudResource" AS r
           SET "lastSeenAt" = now(),
               "otelCollectorStatus" = 'connected',
               "cloudProvider" = 'aws',
               "cloudResourceType" = s.resource_type,
               "telemetryAttributes" = s.attributes::jsonb,
               "providerResourceId" = CASE WHEN s.own_id THEN s.provider_id
                                           ELSE r."providerResourceId" END,
               "cloudRegion" = COALESCE(NULLIF(s.region, ''), r."cloudRegion"),
               "cloudAccountId" = COALESCE(NULLIF(s.account, ''), r."cloudAccountId")
           FROM UNNEST($2::text[], $3::text[], $4::text[], $5::bool[], $6::text[], $7::text[],
                       $8::text[])
                AS s(identifier, resource_type, provider_id, own_id, attributes, region, account)
           WHERE r."projectId" = $1 AND r."resourceIdentifier" = s.identifier
             AND r."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&identifiers)
    .bind(&types)
    .bind(&provider_ids)
    .bind(&own_ids)
    .bind(&attributes)
    .bind(&regions)
    .bind(&accounts)
    .execute(pool)
    .await
    .map_err(failed)?;
    Ok(())
}

/// The top values of a count, the most first then by name (`sumCloudConnectionValues`).
fn top_values(counted: &[(String, i64)]) -> Vec<(String, i64)> {
    let mut sums: Vec<(String, i64)> = Vec::new();
    for (value, count) in counted {
        if value.is_empty() || *count <= 0 {
            continue;
        }
        match sums.iter_mut().find(|(known, _)| known == value) {
            Some((_, total)) => *total += count,
            None => sums.push((value.clone(), *count)),
        }
    }
    sums.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| locale_order(&a.0, &b.0)));
    sums.truncate(SUMMARY_TOP);
    sums
}

/// What the connection holds now, by type and Region, counted by the database (`countHeld`,
/// `summarize`).
async fn count_held(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<(i64, Vec<(String, i64)>, Vec<(String, i64)>), DbError> {
    let rows = sqlx::query(
        r#"SELECT COALESCE("cloudResourceType", '') AS "cloudResourceType",
                  COALESCE("cloudRegion", '') AS "cloudRegion",
                  COUNT(*)::bigint AS "count"
           FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudConnectionId" = $2
             AND "cloudResourceKind" = 'resource' AND "isArchived" = FALSE
             AND "deletedAt" IS NULL
           GROUP BY 1, 2"#,
    )
    .bind(project_id)
    .bind(connection_id)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    let mut total = 0;
    let mut by_type = Vec::new();
    let mut by_region = Vec::new();
    for row in rows {
        let count: i64 = row.try_get("count").map_err(failed)?;
        total += count;
        by_type.push((row.try_get("cloudResourceType").map_err(failed)?, count));
        by_region.push((row.try_get("cloudRegion").map_err(failed)?, count));
    }
    Ok((total, top_values(&by_type), top_values(&by_region)))
}

/// Whether a read has more to add on the next one, within a minute: only while the limit
/// stopped it and it added some, never while the budget refuses new ones (`hasMore`).
pub fn has_more(to_add: usize, added: u64, budget_reached: bool) -> bool {
    to_add > MAX_NEW_RESOURCES_PER_READ && added > 0 && !budget_reached
}

/// Keeps what a read found on the connection's resources (`sync`): new ones linked or
/// created, the ones whose metrics it wrote seen, the ones an account listed in full no
/// longer has archived; then what the connection holds, counted.
pub async fn sync(
    store: &SyncStore<'_>,
    project_id: Uuid,
    connection_id: Uuid,
    linked: &[HeldRow],
    discovered: &[DiscoveredResource],
    reported: &HashSet<String>,
    completely_listed_accounts: &[String],
) -> Result<SyncResult, DbError> {
    let linked_identifiers: HashSet<String> = linked
        .iter()
        .map(|row| row.resource_identifier.to_lowercase())
        .collect();
    let mut discovered_identifiers: HashSet<String> = HashSet::new();
    let mut unknown: Vec<(String, &DiscoveredResource)> = Vec::new();
    for entry in discovered {
        let identifier = monitored::identifier_of(&entry.resource).to_lowercase();
        if !discovered_identifiers.insert(identifier.clone()) {
            continue;
        }
        if !linked_identifiers.contains(&identifier) {
            unknown.push((identifier, entry));
        }
    }

    // What the connection's live rows lack: rows no connection holds first - linked, they take
    // nothing from the budget - then new ones. A row another connection holds is left to it.
    let existing = find_existing(
        store.pool,
        project_id,
        &unknown
            .iter()
            .map(|(_, entry)| monitored::identifier_of(&entry.resource))
            .collect::<Vec<_>>(),
    )
    .await?;
    let mut unheld: Vec<(&DiscoveredResource, Option<Uuid>)> = Vec::new();
    let mut created: Vec<(&DiscoveredResource, Option<Uuid>)> = Vec::new();
    for (identifier, entry) in &unknown {
        match existing.get(identifier) {
            None => created.push((entry, None)),
            Some(row) if row.connection_id.is_none() => unheld.push((entry, Some(row.id))),
            Some(_) => {}
        }
    }
    let to_add: Vec<(&DiscoveredResource, Option<Uuid>)> =
        unheld.into_iter().chain(created).collect();

    // 1. New resources: rows no connection holds, then new ones created; then linked.
    let mut new_ids: Vec<Uuid> = Vec::new();
    let mut budget_reached = false;
    let mut live: Option<i64> = None;
    for (entry, existing_id) in to_add.iter().take(MAX_NEW_RESOURCES_PER_READ) {
        if let Some(id) = existing_id {
            new_ids.push(*id);
            continue;
        }
        let mut live_count = match live {
            Some(count) => count,
            None => count_live(store.pool, project_id).await?,
        };
        let mut resource = entry.resource.clone();
        if let Some(name) = entry
            .display_name
            .as_deref()
            .filter(|name| !name.is_empty())
        {
            resource.name = name.to_string();
        }
        let made = find_or_create(store, project_id, &resource, &mut live_count).await;
        live = Some(live_count);
        match made {
            Ok(Created::Row(id)) => new_ids.push(id),
            Ok(Created::OverBudget) => {
                budget_reached = true;
                break;
            }
            Err(error) => tracing::error!(
                "Cloud connection {connection_id}: a resource could not be saved: {error}"
            ),
        }
    }
    let new_resources = link(store.pool, project_id, connection_id, &new_ids).await?;

    // 2. A resource whose metrics the read wrote is seen; one an account listed is alive.
    let listed_accounts: HashSet<String> = completely_listed_accounts
        .iter()
        .map(|account| account.to_lowercase())
        .collect();
    let seen: Vec<&CloudMonitoredResource> = discovered
        .iter()
        .filter(|entry| {
            reported.contains(&entry.resource.identity_key)
                || listed_accounts.contains(&entry.resource.account_id.to_lowercase())
        })
        .map(|entry| &entry.resource)
        .collect();
    if let Err(error) = record_sightings(store.pool, project_id, &seen).await {
        tracing::error!(
            "Cloud connection {connection_id}: its resources' sightings could not be recorded: {error}"
        );
    }

    // 3. A resource gone from an account listed in full is archived.
    let gone: Vec<Uuid> = linked
        .iter()
        .filter(|row| {
            !row.is_archived
                && listed_accounts.contains(&row.cloud_account_id.to_lowercase())
                && !discovered_identifiers.contains(&row.resource_identifier.to_lowercase())
        })
        .map(|row| row.id)
        .collect();
    let archived_resources = archive(store.pool, project_id, &gone).await?;

    // 4. What the connection holds now, counted.
    let (resource_count, resource_types, regions) =
        count_held(store.pool, project_id, connection_id).await?;
    Ok(SyncResult {
        resource_count,
        resource_types,
        regions,
        new_resources,
        archived_resources,
        has_more: has_more(to_add.len(), new_resources, budget_reached),
        budget_reached,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_names_the_most_first_then_by_name() {
        let counted = vec![
            ("AWS::EC2::Volume".to_string(), 2),
            ("AWS::EC2::Instance".to_string(), 2),
            (String::new(), 9),
            ("AWS::Lambda::Function".to_string(), 3),
            ("AWS::EC2::Volume".to_string(), 2),
        ];
        assert_eq!(
            top_values(&counted),
            vec![
                ("AWS::EC2::Volume".to_string(), 4),
                ("AWS::Lambda::Function".to_string(), 3),
                ("AWS::EC2::Instance".to_string(), 2),
            ]
        );
    }

    #[test]
    fn a_read_has_more_only_while_the_limit_stopped_it() {
        assert!(has_more(501, 500, false));
        assert!(!has_more(500, 500, false));
        assert!(!has_more(501, 0, false));
        assert!(!has_more(900, 200, true));
    }
}
