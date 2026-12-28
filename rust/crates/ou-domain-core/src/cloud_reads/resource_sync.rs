//! The resources a connection holds, kept in step with what its reads find (Node's
//! `CloudConnectionResourceSync.sync`).
//!
//! Every resource a read sees becomes a Cloud Resource - the same row the metrics ingest files
//! that resource's metrics under, found or made by the ingest's own
//! `findOrCreateMonitoredResource` ([`find_or_create`]) by the identity its resolver gives it -
//! and is linked to the connection (`CloudResource.cloudConnectionId`):
//!
//! - a new one is made before its metrics are written, under the name the cloud gives it (an
//!   EC2 instance's Name tag) rather than its id; a row that exists keeps its name;
//! - a row is linked only while no other connection holds it: two connections reading one
//!   account do not take its rows from each other ([`super::holders`] gives an account that one
//!   of them does not read any more to the other);
//! - a resource an account listed in full no longer has is archived the way the silence sweep
//!   archives one; resources found only from their metrics (AWS) never are here;
//! - a resource whose metrics the read wrote is seen ([`record_sighting`]), as the metrics
//!   ingest records one its datapoints name.
//!
//! One read adds [`MAX_NEW_RESOURCES_PER_READ`] at most, and says it has more - the next read
//! comes within a minute - only while that limit stopped it and it added some. New rows are
//! made while the project holds fewer live resources than its budget
//! (`CLOUD_RESOURCE_AUTO_CREATE_BUDGET`).

use super::aws_read::DiscoveredResource;
use super::inventory::{
    is_gone_from_listing, read_tags, same_tags, CompleteListing, InventoryItem,
};
use crate::cloud_budgets::words::locale_order;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use ou_model_hooks::resource_feeds::cleaned_up::{write_archived_lines_in, WhyArchived};
use ou_model_hooks::resource_rules::{
    apply_rules_to_discovered_resource, queue_rules_of_discovered_resource,
};
use ou_telemetry::discovery::cloud_monitored::{
    find_or_create, find_or_create_listed, mark_listed_unchanged, record_listing, record_sighting,
};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// New rows one read makes at most (`MAX_NEW_RESOURCES_PER_READ`).
pub const MAX_NEW_RESOURCES_PER_READ: usize = 500;
/// A connection's live rows read at a time (`LINKED_ROWS_PER_PAGE`).
const LINKED_ROWS_PER_PAGE: i64 = 2000;
/// Identifiers looked up in one statement (`IDENTIFIERS_PER_LOOKUP`).
const IDENTIFIERS_PER_LOOKUP: usize = 1000;
/// How many types and Regions a read's summary names (`CLOUD_CONNECTION_SUMMARY_TOP`).
const SUMMARY_TOP: usize = 12;

/// What a read says when the project's budget refused its new resources
/// (`getResourceBudgetWarning`).
pub fn resource_budget_warning() -> String {
    let budget = ou_telemetry::inventory::settings::current().cloud_resource_auto_create_budget;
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
    /// Its account.
    pub cloud_account_id: String,
    /// Its type.
    pub cloud_resource_type: String,
    /// Its Region.
    pub cloud_region: String,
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

fn failed(error: impl std::fmt::Display) -> DbError {
    DbError::Database(error.to_string())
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
                      COALESCE("cloudAccountId", '') AS "cloudAccountId",
                      COALESCE("cloudResourceType", '') AS "cloudResourceType",
                      COALESCE("cloudRegion", '') AS "cloudRegion",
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
                cloud_account_id: row.try_get("cloudAccountId").map_err(failed)?,
                cloud_resource_type: row.try_get("cloudResourceType").map_err(failed)?,
                cloud_region: row.try_get("cloudRegion").map_err(failed)?,
                is_archived: row.try_get("isArchived").map_err(failed)?,
            });
        }
        if i64::try_from(count).unwrap_or(i64::MAX) < LINKED_ROWS_PER_PAGE {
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
        let lowered: Vec<String> = chunk.iter().map(|id| id.to_lowercase()).collect();
        let rows = sqlx::query(
            r#"SELECT "_id", "resourceIdentifier", "cloudConnectionId"
               FROM "CloudResource"
               WHERE "projectId" = $1
                 AND LOWER("resourceIdentifier") = ANY($2::text[])
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&lowered)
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

/// Archives rows gone from the cloud, the way the silence sweep does, and says so in the Feed of
/// each; how many (`archive`). One a person restored after that (`autoArchivedAt` is still set)
/// stays until the cloud has it again.
async fn archive(pool: &PgPool, project_id: Uuid, ids: &[Uuid]) -> Result<u64, DbError> {
    if ids.is_empty() {
        return Ok(0);
    }
    let archived: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"UPDATE "CloudResource"
           SET "isArchived" = TRUE, "archivedAt" = now(), "autoArchivedAt" = now(),
               "archivedByUserId" = NULL, "otelCollectorStatus" = 'disconnected',
               "healthSeverity" = NULL, "updatedAt" = CURRENT_TIMESTAMP
           WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[])
             AND "isArchived" = FALSE AND "autoArchivedAt" IS NULL AND "deletedAt" IS NULL
           RETURNING "projectId", "_id""#,
    )
    .bind(project_id)
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    write_archived_lines_in(pool, &archived, WhyArchived::GoneFromItsAccount).await;
    Ok(archived.len() as u64)
}

/// The top values of a count, the most first then by name (`sumCloudConnectionValues`).
pub(super) fn top_values(counted: &[(String, i64)]) -> Vec<(String, i64)> {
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

/// Keeps what a read found on the connection's resources (`sync`): new ones linked or made,
/// the ones whose metrics it wrote seen, the ones an account listed in full no longer has
/// archived; then what the connection holds, counted.
///
/// A row is gone from an account the read listed in full only when it is of a type the read
/// lists (`lists_type`): an Azure read keeps the types it reads metrics of, and a network
/// security group or a subnet the inventory keeps is not one of them. Node's read archived
/// those too, each time it listed, and the inventory found them again.
#[allow(clippy::too_many_arguments)]
pub async fn sync(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    linked: &[HeldRow],
    discovered: &[DiscoveredResource],
    reported: &HashSet<String>,
    completely_listed_accounts: &[String],
    lists_type: &(dyn Fn(&str) -> bool + Sync),
) -> Result<SyncResult, DbError> {
    let linked_identifiers: HashSet<String> = linked
        .iter()
        .map(|row| row.resource_identifier.to_lowercase())
        .collect();
    let mut discovered_identifiers: HashSet<String> = HashSet::new();
    let mut unknown: Vec<(String, &DiscoveredResource)> = Vec::new();
    for entry in discovered {
        let identifier = entry.resource.identifier().to_lowercase();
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
        pool,
        project_id,
        &unknown
            .iter()
            .map(|(identifier, _)| identifier.clone())
            .collect::<Vec<_>>(),
    )
    .await?;
    let mut unheld: Vec<(&DiscoveredResource, Option<Uuid>)> = Vec::new();
    let mut made: Vec<(&DiscoveredResource, Option<Uuid>)> = Vec::new();
    for (identifier, entry) in &unknown {
        match existing.get(identifier) {
            None => made.push((entry, None)),
            Some(row) if row.connection_id.is_none() => unheld.push((entry, Some(row.id))),
            Some(_) => {}
        }
    }
    let to_add: Vec<(&DiscoveredResource, Option<Uuid>)> = unheld.into_iter().chain(made).collect();

    // 1. New resources: rows no connection holds, then new ones made; then linked.
    let project_key = project_id.to_string();
    let mut new_ids: Vec<Uuid> = Vec::new();
    let mut budget_reached = false;
    for (entry, existing_id) in to_add.iter().take(MAX_NEW_RESOURCES_PER_READ) {
        if let Some(id) = existing_id {
            new_ids.push(*id);
            continue;
        }
        let mut resource = entry.resource.clone();
        if let Some(name) = entry
            .display_name
            .as_deref()
            .filter(|name| !name.is_empty())
        {
            resource.name = name.to_string();
        }
        match find_or_create(pool, &project_key, &resource).await {
            Ok(Some(id)) => new_ids.push(id),
            // The project's budget is spent: nothing more is made this read.
            Ok(None) => {
                budget_reached = true;
                break;
            }
            Err(error) => tracing::error!(
                "Cloud connection {connection_id}: a resource could not be saved: {error}"
            ),
        }
    }
    let new_resources = link(pool, project_id, connection_id, &new_ids).await?;

    // 2. A resource whose metrics the read wrote is seen; one an account listed is alive.
    let listed_accounts: HashSet<String> = completely_listed_accounts
        .iter()
        .map(|account| account.to_lowercase())
        .collect();
    let seen: Vec<&DiscoveredResource> = discovered
        .iter()
        .filter(|entry| {
            reported.contains(&entry.resource.identifier())
                || listed_accounts.contains(&entry.resource.account_id.to_lowercase())
        })
        .collect();
    if !seen.is_empty() {
        let rows = find_existing(
            pool,
            project_id,
            &seen
                .iter()
                .map(|entry| entry.resource.identifier())
                .collect::<Vec<_>>(),
        )
        .await?;
        for entry in seen {
            if let Some(row) = rows.get(&entry.resource.identifier().to_lowercase()) {
                record_sighting(pool, &row.id.to_string(), &entry.resource).await;
            }
        }
    }

    // 3. A resource gone from an account listed in full is archived.
    let gone: Vec<Uuid> = linked
        .iter()
        .filter(|row| {
            !row.is_archived
                && listed_accounts.contains(&row.cloud_account_id.to_lowercase())
                && lists_type(&row.cloud_resource_type)
                && !discovered_identifiers.contains(&row.resource_identifier.to_lowercase())
        })
        .map(|row| row.id)
        .collect();
    let archived_resources = archive(pool, project_id, &gone).await?;

    // 4. What the connection holds now, counted.
    let (resource_count, resource_types, regions) =
        count_held(pool, project_id, connection_id).await?;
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

/// A row as an inventory compares it (`LinkedRow`): what and where it is, the tags it holds and
/// the hash of what the last listing said of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedRow {
    /// Its id.
    pub id: Uuid,
    /// Its identifier.
    pub resource_identifier: String,
    /// Its type.
    pub cloud_resource_type: String,
    /// Its Region.
    pub cloud_region: String,
    /// Its account.
    pub cloud_account_id: String,
    /// Whether it is archived.
    pub is_archived: bool,
    /// The tags it holds.
    pub cloud_tags: BTreeMap<String, String>,
    /// What the last listing said of it, hashed.
    pub fingerprint: String,
}

const LINKED_ROW_COLUMNS: &str = r#""_id", COALESCE("resourceIdentifier", '') AS "resourceIdentifier",
       COALESCE("cloudResourceType", '') AS "cloudResourceType",
       COALESCE("cloudRegion", '') AS "cloudRegion",
       COALESCE("cloudAccountId", '') AS "cloudAccountId",
       COALESCE("isArchived", FALSE) AS "isArchived", "cloudTags",
       COALESCE("cloudInventoryFingerprint", '') AS "cloudInventoryFingerprint",
       "cloudConnectionId""#;

fn linked_row_of(row: &sqlx::postgres::PgRow) -> Result<(LinkedRow, Option<Uuid>), DbError> {
    let tags: Option<Value> = row.try_get("cloudTags").map_err(failed)?;
    Ok((
        LinkedRow {
            id: row.try_get("_id").map_err(failed)?,
            resource_identifier: row.try_get("resourceIdentifier").map_err(failed)?,
            cloud_resource_type: row.try_get("cloudResourceType").map_err(failed)?,
            cloud_region: row.try_get("cloudRegion").map_err(failed)?,
            cloud_account_id: row.try_get("cloudAccountId").map_err(failed)?,
            is_archived: row.try_get("isArchived").map_err(failed)?,
            cloud_tags: read_tags(tags.as_ref()),
            fingerprint: row.try_get("cloudInventoryFingerprint").map_err(failed)?,
        },
        row.try_get("cloudConnectionId").map_err(failed)?,
    ))
}

/// Every live resource row linked to the connection, as an inventory compares them, a page at
/// a time by id (`loadLinked`).
pub async fn load_linked(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<Vec<LinkedRow>, DbError> {
    let mut linked = Vec::new();
    let mut after: Option<Uuid> = None;
    loop {
        // The columns are this file's own constant.
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {LINKED_ROW_COLUMNS}
               FROM "CloudResource"
               WHERE "projectId" = $1 AND "cloudConnectionId" = $2
                 AND "cloudResourceKind" = 'resource' AND "isArchived" = FALSE
                 AND "deletedAt" IS NULL AND ($3::uuid IS NULL OR "_id" > $3)
               ORDER BY "_id" ASC
               LIMIT $4"#
        )))
        .bind(project_id)
        .bind(connection_id)
        .bind(after)
        .bind(LINKED_ROWS_PER_PAGE)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        let count = rows.len();
        for row in &rows {
            let (linked_row, _) = linked_row_of(row)?;
            after = Some(linked_row.id);
            linked.push(linked_row);
        }
        if i64::try_from(count).unwrap_or(i64::MAX) < LINKED_ROWS_PER_PAGE {
            return Ok(linked);
        }
    }
}

/// The rows of the project, not deleted, with these identifiers - whichever connection holds
/// them, or none - as an inventory compares them, keyed by the identifier lower-cased
/// (`findExisting`).
async fn find_existing_linked(
    pool: &PgPool,
    project_id: Uuid,
    identifiers: &[String],
) -> Result<HashMap<String, (LinkedRow, Option<Uuid>)>, DbError> {
    let mut existing = HashMap::new();
    for chunk in identifiers.chunks(IDENTIFIERS_PER_LOOKUP) {
        let lowered: Vec<String> = chunk.iter().map(|id| id.to_lowercase()).collect();
        // The columns are this file's own constant.
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {LINKED_ROW_COLUMNS}
               FROM "CloudResource"
               WHERE "projectId" = $1 AND LOWER("resourceIdentifier") = ANY($2::text[])
                 AND "deletedAt" IS NULL"#
        )))
        .bind(project_id)
        .bind(&lowered)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        for row in &rows {
            let (linked_row, connection) = linked_row_of(row)?;
            existing.insert(
                linked_row.resource_identifier.to_lowercase(),
                (linked_row, connection),
            );
        }
    }
    Ok(existing)
}

/// Keeps what an inventory listed on the connection's resources (`syncInventory`):
///
/// - a listed resource the connection holds gets what the inventory knows of it, and is alive
///   (`recordInventoryListing`) - or, when the listing says what the last one said, is only
///   marked listed, together with every other such row, a thousand rows a statement;
/// - a listed resource it does not hold is found or made - with its tags already on it, so label
///   and owner rules can match them - and linked, as a read's resources are; one another
///   connection holds is that connection's to write, and is only marked listed;
/// - a resource of a type the inventory listed in full for its account and Region, which the
///   listing no longer has, is gone from the cloud and is archived. A type listed only in part,
///   or a Region the listing did not read, says nothing about what is missing from it.
pub async fn sync_inventory(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    items: &[InventoryItem],
    completely_listed: &[CompleteListing],
    listed_at: DateTime<Utc>,
) -> Result<SyncResult, DbError> {
    let linked = load_linked(pool, project_id, connection_id).await?;
    let mut linked_by_identifier: HashMap<String, LinkedRow> = linked
        .iter()
        .map(|row| (row.resource_identifier.to_lowercase(), row.clone()))
        .collect();

    let mut listed_identifiers: HashSet<String> = HashSet::new();
    let mut listed: Vec<(String, &InventoryItem)> = Vec::new();
    let mut unknown: Vec<(String, &InventoryItem)> = Vec::new();
    for item in items {
        let identifier = item.resource.identifier().to_lowercase();
        if !listed_identifiers.insert(identifier.clone()) {
            continue;
        }
        listed.push((identifier.clone(), item));
        if !linked_by_identifier.contains_key(&identifier) {
            unknown.push((identifier, item));
        }
    }

    // What the connection's live rows lack (`sortUnknown`): a row of its own (archived, or
    // linked since its rows were read) is held; one another connection holds is alive as well,
    // and is left to it but for that; one no connection holds is linked first - it takes nothing
    // from the budget - then new ones.
    let existing = find_existing_linked(
        pool,
        project_id,
        &unknown
            .iter()
            .map(|(identifier, _)| identifier.clone())
            .collect::<Vec<_>>(),
    )
    .await?;
    let mut unheld: Vec<(&InventoryItem, Option<Uuid>)> = Vec::new();
    let mut made: Vec<(&InventoryItem, Option<Uuid>)> = Vec::new();
    let mut unchanged: Vec<Uuid> = Vec::new();
    for (identifier, item) in &unknown {
        match existing.get(identifier) {
            None => made.push((item, None)),
            Some((row, None)) => unheld.push((item, Some(row.id))),
            Some((row, Some(holder))) if *holder == connection_id => {
                linked_by_identifier.insert(identifier.clone(), row.clone());
            }
            Some((row, Some(_))) => unchanged.push(row.id),
        }
    }
    let to_add: Vec<(&InventoryItem, Option<Uuid>)> = unheld.into_iter().chain(made).collect();

    let project_key = project_id.to_string();
    for (identifier, item) in &listed {
        // Another connection's, or one to add (below).
        let Some(row) = linked_by_identifier.get(identifier) else {
            continue;
        };
        let columns = item.listed_columns();
        // Said the same as last time: marked listed below, with the others.
        if !row.fingerprint.is_empty() && row.fingerprint == columns.fingerprint {
            unchanged.push(row.id);
            continue;
        }
        // A listing writes no feed and runs no hooks, so a resource whose tags changed - or that
        // a read found before the inventory gave it any - has its label and owner rules run here.
        let has_other_tags = !item.tags.is_empty() && !same_tags(&row.cloud_tags, &item.tags);
        let id = row.id.to_string();
        let record = async {
            let mut transaction = pool.begin().await?;
            let resource = &item.resource;
            record_listing(&mut *transaction, row.id, resource, &columns, listed_at).await?;
            if has_other_tags {
                queue_rules_of_discovered_resource(
                    &mut transaction,
                    "CloudResource",
                    &project_key,
                    &id,
                )
                .await?;
            }
            transaction.commit().await
        };
        if let Err(error) = record.await {
            tracing::error!(
                "Cloud connection {connection_id}: a resource's listing could not be recorded: {error}"
            );
            continue;
        }
        if has_other_tags {
            apply_rules_to_discovered_resource(pool, "CloudResource", &project_key, &id).await;
        }
    }
    if !unchanged.is_empty() {
        if let Err(error) = mark_listed_unchanged(pool, project_id, &unchanged, listed_at).await {
            tracing::error!(
                "Cloud connection {connection_id}: its listed resources could not be marked listed: {error}"
            );
        }
    }

    // 1. Listed resources the connection does not hold: rows no connection holds, then new ones
    // made; then linked.
    let mut new_ids: Vec<Uuid> = Vec::new();
    let mut budget_reached = false;
    for (item, existing_id) in to_add.iter().take(MAX_NEW_RESOURCES_PER_READ) {
        let columns = item.listed_columns();
        // A row no connection holds (the ingest's): linked, and given the listing.
        if let Some(id) = existing_id {
            new_ids.push(*id);
            if let Err(error) = record_listing(pool, *id, &item.resource, &columns, listed_at).await
            {
                tracing::error!(
                    "Cloud connection {connection_id}: a listed resource could not be saved: {error}"
                );
            }
            continue;
        }
        let resource = match item.display_name.as_deref().filter(|name| !name.is_empty()) {
            Some(name) => item.resource.named(name),
            None => item.resource.clone(),
        };
        match find_or_create_listed(pool, &project_key, &resource, Some(&columns)).await {
            // The project's budget is spent: nothing more is made this listing.
            Ok(None) => {
                budget_reached = true;
                break;
            }
            Ok(Some(row)) => {
                new_ids.push(row.id);
                // A row that was there already (made since it was looked up) gets the listing too.
                if !row.created {
                    if let Err(error) =
                        record_listing(pool, row.id, &item.resource, &columns, listed_at).await
                    {
                        tracing::error!(
                            "Cloud connection {connection_id}: a listed resource could not be saved: {error}"
                        );
                    }
                }
            }
            Err(error) => tracing::error!(
                "Cloud connection {connection_id}: a listed resource could not be saved: {error}"
            ),
        }
    }
    let new_resources = link(pool, project_id, connection_id, &new_ids).await?;

    // 2. Gone: of a type listed in full for its account and Region, and not listed.
    let gone: Vec<Uuid> = linked
        .iter()
        .filter(|row| {
            !row.is_archived
                && !listed_identifiers.contains(&row.resource_identifier.to_lowercase())
                && is_gone_from_listing(
                    &row.cloud_account_id,
                    &row.cloud_resource_type,
                    &row.cloud_region,
                    completely_listed,
                )
        })
        .map(|row| row.id)
        .collect();
    let archived_resources = archive(pool, project_id, &gone).await?;

    let (resource_count, resource_types, regions) =
        count_held(pool, project_id, connection_id).await?;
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
    use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
    use serde_json::Map;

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

    #[tokio::test]
    async fn resource_sync_and_sync_inventory_pg_lifecycle_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let conn1 = Uuid::new_v4();
        let conn2 = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'ResSync', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("rs-{}", pid.simple()))
        .execute(&pool)
        .await?;
        for (cid, name) in [(conn1, "AWS 1"), (conn2, "AWS 2")] {
            sqlx::query(
                r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets", "isEnabled", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, 'aws', '{}'::jsonb, TRUE, NOW(), NOW(), 1)"#,
            )
            .bind(cid)
            .bind(pid)
            .bind(name)
            .execute(&pool)
            .await?;
        }

        let make_res = |id: &str| {
            let mut attrs = BTreeMap::new();
            attrs.insert("resource.cloud.provider".into(), "aws".into());
            attrs.insert("resource.cloud.account.id".into(), "111122223333".into());
            attrs.insert("resource.cloud.region".into(), "us-east-1".into());
            attrs.insert("Namespace".into(), "AWS/EC2".into());
            attrs.insert("MetricName".into(), "CPUUtilization".into());
            attrs.insert("Dimensions.InstanceId".into(), id.into());
            MonitoredResource::of("amazonaws.com/AWS/EC2/CPUUtilization", &attrs)
        };
        let r1 = make_res("i-001").ok_or("r1")?;
        let r2 = make_res("i-002").ok_or("r2")?;
        let r3 = make_res("i-003").ok_or("r3")?;

        // Seed an unheld row for r2 and another connection's row for r3
        sqlx::query(
            r#"INSERT INTO "CloudResource" (
                   "_id", "projectId", "cloudConnectionId", "name", "slug", "resourceIdentifier",
                   "cloudProvider", "cloudResourceType", "cloudRegion", "cloudAccountId",
                   "cloudResourceKind", "isArchived", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $3, NULL, 'i-002', $4, $5, 'aws', 'AWS::EC2::Instance', 'us-east-1', '111122223333', 'resource', FALSE, NOW(), NOW(), 1),
                        ($2, $3, $6, 'i-003', $7, $8, 'aws', 'AWS::EC2::Instance', 'us-east-1', '111122223333', 'resource', FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(format!("unheld-{}", Uuid::new_v4().simple()))
        .bind(r2.identifier())
        .bind(conn2)
        .bind(format!("other-{}", Uuid::new_v4().simple()))
        .bind(r3.identifier())
        .execute(&pool)
        .await?;

        // 1. sync: creates r1, links unheld r2, skips conn2's r3, deduplicates r1
        let discovered = vec![
            DiscoveredResource {
                resource: r1.clone(),
                display_name: Some("web-1".into()),
            },
            DiscoveredResource {
                resource: r1.clone(),
                display_name: None,
            },
            DiscoveredResource {
                resource: r2.clone(),
                display_name: None,
            },
            DiscoveredResource {
                resource: r3.clone(),
                display_name: None,
            },
        ];
        let reported = HashSet::from([r1.identifier()]);
        let s1 = sync(
            &pool,
            pid,
            conn1,
            &[],
            &discovered,
            &reported,
            &["111122223333".to_string()],
            &|_| true,
        )
        .await?;
        assert_eq!(s1.new_resources, 2);
        assert_eq!(s1.resource_count, 2);

        // 2. sync_inventory: lists r1 with tags (changed -> record_listing), omits r2 -> archives r2!
        let now = Utc::now();
        let inv_item = InventoryItem {
            resource: r1.clone(),
            display_name: Some("web-1".into()),
            tags: BTreeMap::from([("env".into(), "prod".into())]),
            properties: Map::new(),
            relationships: Vec::new(),
            endpoints: Vec::new(),
        };
        let complete = vec![CompleteListing {
            account_id: "111122223333".into(),
            resource_types: vec!["AWS::EC2::Instance".into()],
            regions: Some(vec!["us-east-1".into()]),
        }];
        let si1 = sync_inventory(
            &pool,
            pid,
            conn1,
            &[inv_item.clone(), inv_item.clone()],
            &complete,
            now,
        )
        .await?;
        assert_eq!(si1.archived_resources, 1);
        // Its Feed says that it went, and why.
        let feed: Vec<(String, String, String, String)> = sqlx::query_as(
            r#"SELECT r."name", f."cloudResourceFeedEventType", f."feedInfoInMarkdown",
                      f."moreInformationInMarkdown"
               FROM "CloudResourceFeed" f JOIN "CloudResource" r ON r."_id" = f."cloudResourceId"
               WHERE f."projectId" = $1 AND f."cloudResourceFeedEventType" <> 'CloudResourceCreated'"#,
        )
        .bind(pid)
        .fetch_all(&pool)
        .await?;
        let [(name, event, says, beside)] = feed.as_slice() else {
            return Err(format!("not one line: {feed:?}").into());
        };
        assert_eq!(
            (name.as_str(), event.as_str()),
            ("i-002", "CloudResourceArchived")
        );
        assert!(
            says.starts_with("🗄️ [Cloud Resource i-002](")
                && says.ends_with(
                    ") was automatically archived - its cloud account no longer has it."
                ),
            "{says}"
        );
        assert!(
            beside.starts_with("Its cloud account was listed, and it was not there any more. "),
            "{beside}"
        );

        // 3. Second sync_inventory with identical item -> hits unchanged fingerprint path (mark_listed_unchanged)!
        let si2 = sync_inventory(&pool, pid, conn1, &[inv_item], &complete, now).await?;
        assert_eq!(si2.archived_resources, 0);
        assert_eq!(si2.resource_count, 1);

        // 4. Re-discover r2 through sync_inventory (already owned archived row -> linked_by_identifier branch) + new r4,
        // and list r3, which conn2 holds
        let r4 = make_res("i-004").ok_or("r4")?;
        let si3 = sync_inventory(
            &pool,
            pid,
            conn1,
            &[
                InventoryItem {
                    resource: r2.clone(),
                    display_name: None,
                    tags: BTreeMap::new(),
                    properties: Map::new(),
                    relationships: Vec::new(),
                    endpoints: Vec::new(),
                },
                InventoryItem {
                    resource: r4.clone(),
                    display_name: Some("web-4".into()),
                    tags: BTreeMap::new(),
                    properties: Map::new(),
                    relationships: Vec::new(),
                    endpoints: Vec::new(),
                },
                InventoryItem {
                    resource: r3.clone(),
                    display_name: Some("web-3".into()),
                    tags: BTreeMap::from([("env".into(), "prod".into())]),
                    properties: Map::new(),
                    relationships: Vec::new(),
                    endpoints: Vec::new(),
                },
            ],
            &[],
            now,
        )
        .await?;
        assert_eq!(si3.new_resources, 1);
        // A resource that is listed is alive, whichever connection holds it (#18849): it stays
        // conn2's, with what conn2 wrote of it.
        let listed_for_conn2: (Option<Uuid>, bool, bool) = sqlx::query_as(
            r#"SELECT "cloudConnectionId", "inventoriedAt" IS NOT NULL AND "lastSeenAt" IS NOT NULL,
                      "cloudTags" IS NULL
               FROM "CloudResource" WHERE "projectId" = $1 AND "resourceIdentifier" = $2"#,
        )
        .bind(pid)
        .bind(r3.identifier())
        .fetch_one(&pool)
        .await?;
        assert_eq!(listed_for_conn2, (Some(conn2), true, true));

        // 5. sync archives r4 when only r1 is discovered & account completely listed
        let held = load_linked(&pool, pid, conn1)
            .await?
            .into_iter()
            .map(|row| HeldRow {
                id: row.id,
                resource_identifier: row.resource_identifier,
                cloud_resource_type: row.cloud_resource_type,
                cloud_region: row.cloud_region,
                cloud_account_id: row.cloud_account_id,
                is_archived: row.is_archived,
            })
            .collect::<Vec<_>>();
        let s2 = sync(
            &pool,
            pid,
            conn1,
            &held,
            &[DiscoveredResource {
                resource: r1,
                display_name: None,
            }],
            &HashSet::new(),
            &["111122223333".to_string()],
            &|_| true,
        )
        .await?;
        assert!(s2.archived_resources >= 1);
        assert!(resource_budget_warning().contains("CLOUD_RESOURCE_AUTO_CREATE_BUDGET"));
        assert!(matches!(failed("boom"), DbError::Database(ref msg) if msg == "boom"));
        Ok(())
    }
}
