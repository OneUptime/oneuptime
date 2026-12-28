//! Finding every data store a project has, without anyone adding one (Node's
//! `Server/Utils/DataSecurity/DataSecurityDiscovery.ts` at `9d77202ce4e`).
//!
//! A store comes from wherever OneUptime already knows of it: the cloud inventory, with the few
//! safe properties it keeps; the Database product's servers; the service map, for a database
//! services talk to that neither of those covers; the cloud data-security reads
//! ([`record_cloud_reads`]); a service's telemetry ([`ensure_telemetry_store`]); and OneUptime
//! itself ([`super::declared_stores`]).
//!
//! Every source builds the same key for the same store ([`super::kinds`]), so a store found
//! twice is one row, and only what changed on it is written ([`super::store_row`]). A person's own
//! settings are never overwritten. A store whose source is gone is archived with its history, never
//! deleted, and its issues resolve with it; one found again is restored.

use super::access::{sync_read_access, AccessEntry, FoundAccess, UnreadAccess};
use super::cloud::note_read_in_part;
use super::content_scan::claim::make_due_where_unread;
use super::declared_stores::Declare;
use super::feed::{write_store_event, StoreEvent};
use super::integrations::dashboard_of;
use super::jobs::queue_evaluation;
use super::kinds::{
    canonical_gcp_bucket_resource_id, cloud_store_key, database_server_store_key, environment,
    infer_environment, kind, kind_for_cloud_resource_type, kind_info, kind_of_database_engine,
    source, telemetry_store_key, traced_database_store_key, DATA_STORE_KINDS, DECLARED_KINDS,
    SWEEP_STORE_SOURCES, TELEMETRY_KINDS,
};
use super::posture::{access_uses_of, Fact, Posture, ACCESS};
use super::reconciler::Reconciler;
use super::row_changes::{changed_columns, is_seen_since};
use super::store_row::StoreRow;
use crate::data_observability::watched_tables::stop_judging_tables;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_database_agent::js::{js_string_to_number, utf16_prefix};
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_model_hooks::DashboardUrl;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// The most stores one discovery makes, and one cloud read records (`MAX_DISCOVERED`).
const MAX_DISCOVERED: usize = 10_000;
/// The rows of a source one statement reads.
const SOURCE_PAGE_SIZE: i64 = 1000;
/// How often a store found again exactly as its row says is marked seen
/// (`STORE_SEEN_REFRESH_IN_MS`).
const STORE_SEEN_REFRESH: Duration = Duration::hours(1);

/// The kinds whose posture inventory's own properties say (`INVENTORY_POSTURE_KINDS`).
const INVENTORY_POSTURE_KINDS: [&str; 3] = [
    kind::AWS_RDS_INSTANCE,
    kind::AWS_RDS_CLUSTER,
    kind::AWS_DYNAMODB_TABLE,
];

/// A store a source lists (`DiscoveredStore`).
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredStore {
    /// What identifies it in its project.
    pub store_key: String,
    /// Its name.
    pub name: String,
    /// Its kind.
    pub kind: &'static str,
    /// Its source ([`source`]).
    pub discovered_from: &'static str,
    /// What the source says of it, by column.
    pub columns: Map<String, Value>,
    /// Whether its posture is a read's, whole - not inventory's few properties.
    pub posture_is_full: bool,
    /// When its configuration was read, for a cloud read's store.
    pub configuration_read_at: Option<DateTime<Utc>>,
}

fn iso(at: DateTime<Utc>) -> Value {
    json!(at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn cut(text: &str, max: usize) -> String {
    utf16_prefix(text, max).to_string()
}

/// `booleanOf`: a property that is a boolean, or text of one; `null` for anything else, and
/// nothing for one that is absent.
fn boolean_of(properties: &Map<String, Value>, key: &str) -> Option<Value> {
    Some(match properties.get(key)? {
        Value::Bool(value) => json!(value),
        Value::String(text) if text == "true" => json!(true),
        Value::String(text) if text == "false" => json!(false),
        _ => Value::Null,
    })
}

/// `postureFromInventory`: what inventory's own properties already say about a store's posture,
/// until a data-security read replaces it with the full picture.
pub fn posture_from_inventory(
    of_kind: &str,
    properties: Option<&Map<String, Value>>,
    inventoried_at: DateTime<Utc>,
) -> Option<Value> {
    let properties = properties?;
    let mut posture = Map::from_iter([("readAt".to_string(), iso(inventoried_at))]);
    let mut keep = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            posture.insert(key.to_string(), value);
        }
    };
    match of_kind {
        kind::AWS_RDS_INSTANCE | kind::AWS_RDS_CLUSTER => {
            let retention = match properties.get("BackupRetentionPeriod") {
                Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
                Some(Value::String(text)) => js_string_to_number(text),
                Some(Value::Null) => 0.0,
                _ => f64::NAN,
            };
            keep(
                "encryptedAtRest",
                boolean_of(properties, "StorageEncrypted"),
            );
            keep(
                "publicNetworkAccess",
                boolean_of(properties, "PubliclyAccessible"),
            );
            keep(
                "deletionProtection",
                boolean_of(properties, "DeletionProtection"),
            );
            let is_known = retention.is_finite();
            keep(
                "backupRetentionDays",
                Some(if is_known {
                    crate::data_observability::js::json_number(retention)
                } else {
                    Value::Null
                }),
            );
            keep(
                "backupsEnabled",
                Some(if is_known {
                    json!(retention > 0.0)
                } else {
                    Value::Null
                }),
            );
        }
        kind::AWS_DYNAMODB_TABLE => {
            keep("encryptedAtRest", Some(json!(true)));
            keep(
                "pointInTimeRecovery",
                boolean_of(
                    properties,
                    "PointInTimeRecoverySpecification.PointInTimeRecoveryEnabled",
                ),
            );
            keep(
                "deletionProtection",
                boolean_of(properties, "DeletionProtectionEnabled"),
            );
        }
        _ => return None,
    }
    Some(Value::Object(posture))
}

/// A store's row, as discovery and the cloud reads compare it with what they found.
#[derive(Debug, Clone)]
pub struct KnownStore {
    id: Uuid,
    store_key: String,
    discovered_from: String,
    is_archived: bool,
    last_seen_at: Option<DateTime<Utc>>,
    /// Its columns, as JSON.
    row: Map<String, Value>,
}

impl KnownStore {
    fn text(&self, column: &str) -> &str {
        self.row
            .get(column)
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    /// What its source called it when it was last seen there; the name shown, of a store whose
    /// row does not say so yet.
    fn name_at_source(&self) -> &str {
        match self.text(NAME_AT_SOURCE) {
            "" => self.text("name"),
            name => name,
        }
    }
}

/// The column of `DataStore`, not in the model, that says what its source last called a store: one
/// with another name was named by a person.
const NAME_AT_SOURCE: &str = "nameAtSource";

const COMPARED_COLUMNS: &str = r#""_id", "storeKey", "kind", "discoveredFrom", "isArchived", "name", "nameAtSource", "environment", "posture", "configurationReadAt", "lastSeenAt", "cloudResourceId", "providerResourceId", "cloudAccountNumber", "region", "cloudTags", "cloudConnectionId", "cloudAccountId", "databaseServerId", "sizeInBytes", "objectCount", "lastActivityAt""#;

fn known_store(row: Value) -> Option<KnownStore> {
    let row = match row {
        Value::Object(row) => row,
        _ => return None,
    };
    let text = |column: &str| row.get(column).and_then(Value::as_str).unwrap_or_default();
    Some(KnownStore {
        id: Uuid::parse_str(text("_id")).ok()?,
        store_key: text("storeKey").to_string(),
        discovered_from: text("discoveredFrom").to_string(),
        is_archived: row.get("isArchived") == Some(&Value::Bool(true)),
        last_seen_at: DateTime::parse_from_rfc3339(text("lastSeenAt"))
            .ok()
            .map(|at| at.with_timezone(&Utc)),
        row,
    })
}

/// `readExisting`: every store discovery keeps in step with a source, by its key - all of them,
/// never only the newest. A service's telemetry stores and the declared ones are left out.
async fn read_existing(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<HashMap<String, KnownStore>, sqlx::Error> {
    let left_out: Vec<String> = TELEMETRY_KINDS
        .iter()
        .chain(&DECLARED_KINDS)
        .map(|kind| (*kind).to_string())
        .collect();
    let sql = format!(
        r#"SELECT to_jsonb(store) FROM (
             SELECT {COMPARED_COLUMNS} FROM "DataStore"
             WHERE "projectId" = $1 AND "kind" <> ALL($2) AND "deletedAt" IS NULL
               AND "_id" > $3
             ORDER BY "_id" LIMIT $4) AS store"#
    );
    let mut existing = HashMap::new();
    let mut after = Uuid::nil();
    loop {
        let page: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(&left_out)
            .bind(after)
            .bind(SOURCE_PAGE_SIZE)
            .fetch_all(pool)
            .await?;
        let read = i64::try_from(page.len()).unwrap_or(0);
        for store in page.into_iter().filter_map(known_store) {
            after = after.max(store.id);
            existing.insert(store.store_key.clone(), store);
        }
        if read < SOURCE_PAGE_SIZE {
            return Ok(existing);
        }
    }
}

/// `readStoresByKey`: the project's stores of these keys, by key.
async fn read_by_key(
    pool: &PgPool,
    project_id: Uuid,
    keys: &[String],
) -> Result<HashMap<String, KnownStore>, sqlx::Error> {
    let sql = format!(
        r#"SELECT to_jsonb(store) FROM (
             SELECT {COMPARED_COLUMNS} FROM "DataStore"
             WHERE "projectId" = $1 AND "storeKey" = ANY($2) AND "deletedAt" IS NULL) AS store"#
    );
    let mut stores = HashMap::new();
    for chunk in keys.chunks(1000) {
        let rows: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(chunk)
            .fetch_all(pool)
            .await?;
        stores.extend(
            rows.into_iter()
                .filter_map(known_store)
                .map(|store| (store.store_key.clone(), store)),
        );
    }
    Ok(stores)
}

/// What its source calls `store`, as a row holds it: its kind for one without a name.
fn source_name(store: &DiscoveredStore) -> String {
    let name = cut(&store.name, 500);
    if name.is_empty() {
        store.kind.to_string()
    } else {
        name
    }
}

/// `getStoreChanges`: the columns a store's row needs written to say what a source found of it
/// now. The name a person gave it stays, one nobody changed follows its source; an environment
/// once known stays, and inventory's posture never replaces a fuller one.
pub fn store_changes(store: &DiscoveredStore, existing: &KnownStore) -> Map<String, Value> {
    let mut wanted = store.columns.clone();
    let name = source_name(store);
    if existing.name_at_source() == existing.text("name") {
        wanted.insert("name".to_string(), json!(name));
    }
    wanted.insert(NAME_AT_SOURCE.to_string(), json!(name));
    let known_environment = existing.text("environment");
    if !known_environment.is_empty() && known_environment != environment::UNKNOWN {
        wanted.remove("environment");
    }
    let has_posture = existing
        .row
        .get("posture")
        .is_some_and(|posture| !posture.is_null());
    let was_read = existing
        .row
        .get("configurationReadAt")
        .is_some_and(|at| !at.is_null())
        || existing.discovered_from == source::CLOUD_READ;
    if !store.posture_is_full && has_posture && was_read {
        wanted.remove("posture");
    }
    changed_columns(&wanted, &existing.row)
}

/// What one store's row says after it was recorded (`RecordedStore`).
#[derive(Debug, Clone, Copy)]
struct Recorded {
    id: Uuid,
    is_created: bool,
    /// Nothing about it changed: it was only seen again.
    is_unchanged: bool,
    /// Its posture moved, or it is back: its checks run again.
    is_evaluation_due: bool,
}

/// Where discovery reads and writes.
#[derive(Debug, Clone, Copy)]
struct Discovery<'a> {
    service: &'a PgService,
    pool: &'a PgPool,
    dashboard: &'a DashboardUrl,
    project_id: Uuid,
    now: DateTime<Utc>,
}

impl Discovery<'_> {
    /// The row of a store of the project.
    fn row(&self, id: Uuid) -> StoreRow<'_> {
        StoreRow {
            service: Some(self.service),
            pool: self.pool,
            id,
            project_id: Some(self.project_id),
        }
    }

    /// `upsert`: creates a store, or brings an existing one up to date; an archived one found
    /// again is restored.
    async fn upsert(
        &self,
        store: &DiscoveredStore,
        existing: Option<&KnownStore>,
    ) -> Result<Recorded, String> {
        let Some(existing) = existing else {
            return self.create(store).await;
        };
        let mut changed = store_changes(store, existing);
        let posture_changed = changed.contains_key("posture");
        if changed.is_empty() && !existing.is_archived {
            return Ok(Recorded {
                id: existing.id,
                is_created: false,
                is_unchanged: true,
                is_evaluation_due: false,
            });
        }
        changed.insert("lastSeenAt".to_string(), iso(self.now));
        // A read's posture is written whole, read when its configuration was.
        if let Some(read_at) = store.configuration_read_at {
            changed.insert("configurationReadAt".to_string(), iso(read_at));
            if let Some(posture) = store.columns.get("posture") {
                changed.insert("posture".to_string(), posture.clone());
            }
        }
        if existing.is_archived {
            changed.insert("isArchived".to_string(), json!(false));
        }
        if let Some(connection) = changed.get("cloudConnectionId").and_then(Value::as_str) {
            make_due_where_unread(self.pool, existing.id, connection, self.now)
                .await
                .map_err(|error| error.to_string())?;
        }
        (self.row(existing.id))
            .write(Value::Object(changed))
            .await
            .map_err(|error| error.to_string())?;
        // Found again: the store's timeline says it is back.
        if existing.is_archived {
            self.say(existing.id, StoreEvent::Restored).await;
        }
        Ok(Recorded {
            id: existing.id,
            is_created: false,
            is_unchanged: false,
            is_evaluation_due: posture_changed || existing.is_archived,
        })
    }

    async fn say(&self, store_id: Uuid, event: StoreEvent<'_>) {
        write_store_event(
            self.service,
            self.pool,
            self.dashboard,
            self.project_id,
            store_id,
            event,
        )
        .await;
    }

    async fn create(&self, store: &DiscoveredStore) -> Result<Recorded, String> {
        let table = find_table("DataStore").ok_or("the store table is unknown")?;
        let mut row = store.columns.clone();
        let info = kind_info(store.kind);
        row.extend(object(json!({
            "projectId": self.project_id.to_string(),
            "storeKey": store.store_key,
            "name": source_name(store),
            "kind": store.kind,
            "provider": info.map(|info| info.provider),
            "family": info.map(|info| info.family),
            "discoveredFrom": store.discovered_from,
            "firstSeenAt": iso(self.now),
            "lastSeenAt": iso(self.now),
            "nextContentScanAt": iso(self.now),
        })));
        if let Some(read_at) = store.configuration_read_at {
            row.insert("configurationReadAt".to_string(), iso(read_at));
        }
        let created = self
            .service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await
            .map_err(|error| error.to_string())?;
        let id = created
            .record
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .and_then(|id| Uuid::parse_str(&id).ok())
            .ok_or_else(|| format!("The store {} was made without an id.", store.store_key))?;
        // Where this fails, the next discovery writes it.
        if let Err(error) =
            sqlx::query(r#"UPDATE "DataStore" SET "nameAtSource" = "name" WHERE "_id" = $1"#)
                .bind(id)
                .execute(self.pool)
                .await
        {
            tracing::warn!(
                "DataSecurity: the name store {id} has at its source was not written: {error}"
            );
        }
        Ok(Recorded {
            id,
            is_created: true,
            is_unchanged: false,
            is_evaluation_due: true,
        })
    }

    /// `archiveGone`: a store a sweep found whose source no longer lists it is archived, and its
    /// issues are resolved, by a later sweep when this one could not.
    async fn archive_gone(
        &self,
        existing: &HashMap<String, KnownStore>,
        covered: &HashSet<String>,
    ) -> Result<usize, sqlx::Error> {
        let mut archived = 0;
        let mut gone: Vec<Uuid> = Vec::new();
        for store in existing.values().filter(|store| {
            SWEEP_STORE_SOURCES.contains(&store.discovered_from.as_str())
                && !covered.contains(&store.store_key)
        }) {
            gone.push(store.id);
            if store.is_archived {
                continue;
            }
            // Nobody reads its tables any more, so nobody knows when they change either. This comes
            // first: where the store cannot be archived now, the next sweep does both again.
            stop_judging_tables(self.pool, &[store.id]).await?;
            // Its issues go with it, so it has none open, and no risk.
            let gone_from_its_source = json!({
                "isArchived": true,
                "openIssueCount": 0,
                "highestIssueSeverity": null,
                "riskScore": 0,
            });
            self.row(store.id).write(gone_from_its_source).await?;
            archived += 1;
            // Its timeline says why it left the everyday lists.
            self.say(
                store.id,
                StoreEvent::Archived {
                    discovered_from: &store.discovered_from,
                },
            )
            .await;
        }
        let reconciler = Reconciler {
            service: self.service,
            pool: self.pool,
        };
        reconciler
            .resolve_issues_of_archived_stores(self.project_id, &gone, self.now)
            .await?;
        Ok(archived)
    }

    /// `DataStoreService.markSeen`: stores found again exactly as their rows say, marked seen.
    async fn mark_seen(
        &self,
        ids: &[Uuid],
        not_seen_since: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        for chunk in ids.chunks(1000) {
            let marked: Vec<Uuid> = sqlx::query_scalar(
                r#"UPDATE "DataStore" SET "lastSeenAt" = $3
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
                     AND ("lastSeenAt" IS NULL OR "lastSeenAt" < $4)
                   RETURNING "_id""#,
            )
            .bind(self.project_id)
            .bind(chunk)
            .bind(self.now)
            .bind(not_seen_since)
            .fetch_all(self.pool)
            .await?;
            self.service
                .announce_bookkeeping("DataStore", self.project_id, &marked, &["lastSeenAt"])
                .await;
        }
        Ok(())
    }
}

/// `accountIds`: the project's cloud accounts, by provider and number.
async fn account_ids(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<HashMap<(String, String), Uuid>, sqlx::Error> {
    let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "provider", "accountId" FROM "CloudAccount"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT 5000"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, provider, account)| {
            (
                (provider.unwrap_or_default(), account.unwrap_or_default()),
                id,
            )
        })
        .collect())
}

#[derive(Debug)]
struct ResourceRow {
    id: Uuid,
    name: Option<String>,
    provider: Option<String>,
    region: Option<String>,
    account: Option<String>,
    resource_type: Option<String>,
    provider_resource_id: Option<String>,
    resource_identifier: Option<String>,
    tags: Option<Value>,
    connection_id: Option<Uuid>,
    inventoried_at: Option<DateTime<Utc>>,
    /// Read only for the kinds whose posture they say.
    properties: Option<Value>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for ResourceRow {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            provider: row.try_get("cloudProvider")?,
            region: row.try_get("cloudRegion")?,
            account: row.try_get("cloudAccountId")?,
            resource_type: row.try_get("cloudResourceType")?,
            provider_resource_id: row.try_get("providerResourceId")?,
            resource_identifier: row.try_get("resourceIdentifier")?,
            tags: row.try_get("cloudTags")?,
            connection_id: row.try_get("cloudConnectionId")?,
            inventoried_at: row.try_get("inventoriedAt")?,
            properties: row.try_get("cloudProperties")?,
        })
    }
}

/// `fromCloudInventory`: every data-store resource of the project's cloud inventory, a page at
/// a time.
async fn from_cloud_inventory(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<DiscoveredStore>, sqlx::Error> {
    let accounts = account_ids(pool, project_id).await?;
    let types = |with_posture: bool| -> Vec<String> {
        DATA_STORE_KINDS
            .iter()
            .filter(|info| INVENTORY_POSTURE_KINDS.contains(&info.kind) == with_posture)
            .filter_map(|info| info.cloud_resource_type)
            .map(str::to_string)
            .collect()
    };
    let (posture_types, all_types) = {
        let posture = types(true);
        let mut all = types(false);
        all.extend(posture.iter().cloned());
        (posture, all)
    };
    let mut stores = Vec::new();
    let mut after = Uuid::nil();
    loop {
        let page: Vec<ResourceRow> = sqlx::query_as(
            r#"SELECT "_id", "name", "cloudProvider", "cloudRegion", "cloudAccountId",
                      "cloudResourceType", "providerResourceId", "resourceIdentifier",
                      to_jsonb("cloudTags") AS "cloudTags", "cloudConnectionId", "inventoriedAt",
                      CASE WHEN "cloudResourceType" = ANY($3) THEN to_jsonb("cloudProperties") END
                        AS "cloudProperties"
               FROM "CloudResource"
               WHERE "projectId" = $1 AND "isArchived" = false AND "cloudResourceType" = ANY($2)
                 AND "deletedAt" IS NULL AND "_id" > $4
               ORDER BY "_id" LIMIT $5"#,
        )
        .bind(project_id)
        .bind(&all_types)
        .bind(&posture_types)
        .bind(after)
        .bind(SOURCE_PAGE_SIZE)
        .fetch_all(pool)
        .await?;
        let read = i64::try_from(page.len()).unwrap_or(0);
        if let Some(last) = page.last() {
            after = last.id;
        }
        stores.extend(
            page.iter()
                .filter_map(|resource| store_of_resource(resource, &accounts, now)),
        );
        if read < SOURCE_PAGE_SIZE {
            return Ok(stores);
        }
    }
}

/// Prefix of legacy Google Cloud Storage bucket store keys built from Cloud Monitoring's
/// `//storage.googleapis.com/projects/_/buckets/<name>` resource IDs before canonicalization.
const LEGACY_GCP_BUCKET_KEY_PATTERN: &str =
    "cloud:gcp:Google Cloud Storage Bucket://storage.googleapis.com/projects/%/buckets/%";

/// Canonicalizes a cloud store's `providerResourceId` when its provider uses more than one
/// resource name for the same store (such as GCS buckets in inventory vs Cloud Asset Inventory).
fn canonical_provider_resource_id(provider: &str, of_kind: &str, raw_id: &str) -> String {
    if provider == "gcp" && of_kind == kind::GCP_STORAGE_BUCKET {
        if let Some(canon) = canonical_gcp_bucket_resource_id(raw_id) {
            return canon;
        }
    }
    raw_id.to_string()
}

/// Joins any existing duplicate Google Cloud Storage bucket rows in `project_id` created when
/// Cloud Inventory (`//storage.googleapis.com/projects/_/buckets/NAME`) and Cloud Asset reads
/// (`//storage.googleapis.com/NAME`) produced two distinct `storeKey` values for one bucket.
/// Keeps the row with posture/configuration read data, moves findings, issues, access, owners,
/// labels, scans, and feed entries onto it, and removes the duplicate row.
pub async fn merge_legacy_gcp_bucket_stores(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<usize, sqlx::Error> {
    struct BucketRow {
        id: Uuid,
        store_key: String,
        provider_resource_id: Option<String>,
        configuration_read_at: Option<DateTime<Utc>>,
        posture: Option<Value>,
        is_archived: bool,
        deleted_at: Option<DateTime<Utc>>,
    }

    impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for BucketRow {
        fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
            use sqlx::Row as _;
            Ok(Self {
                id: row.try_get("_id")?,
                store_key: row.try_get("storeKey")?,
                provider_resource_id: row.try_get("providerResourceId")?,
                configuration_read_at: row.try_get("configurationReadAt")?,
                posture: row.try_get("posture")?,
                is_archived: row.try_get("isArchived")?,
                deleted_at: row.try_get("deletedAt")?,
            })
        }
    }

    let legacy_rows: Vec<BucketRow> = sqlx::query_as(
        r#"SELECT "_id", "storeKey", "providerResourceId", "configurationReadAt",
                  "posture", "isArchived", "deletedAt"
           FROM "DataStore"
           WHERE "projectId" = $1
             AND "kind" = $2
             AND "deletedAt" IS NULL
             AND "storeKey" LIKE $3
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .bind(kind::GCP_STORAGE_BUCKET)
    .bind(LEGACY_GCP_BUCKET_KEY_PATTERN)
    .fetch_all(pool)
    .await?;

    if legacy_rows.is_empty() {
        return Ok(0);
    }

    let key_prefix = format!("cloud:gcp:{}:", kind::GCP_STORAGE_BUCKET);
    let mut merged = 0usize;
    for legacy in legacy_rows {
        let raw_id = legacy
            .store_key
            .strip_prefix(&key_prefix)
            .or(legacy.provider_resource_id.as_deref())
            .unwrap_or_default();
        let Some(canon_provider_id) = canonical_gcp_bucket_resource_id(raw_id) else {
            continue;
        };
        let canon_key = cloud_store_key("gcp", kind::GCP_STORAGE_BUCKET, &canon_provider_id);
        if canon_key == legacy.store_key {
            continue;
        }

        let mut tx = pool.begin().await?;
        let existing_canon: Option<BucketRow> = sqlx::query_as(
            r#"SELECT "_id", "storeKey", "providerResourceId", "configurationReadAt",
                      "posture", "isArchived", "deletedAt"
               FROM "DataStore"
               WHERE "projectId" = $1 AND "storeKey" = $2
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&canon_key)
        .fetch_optional(&mut *tx)
        .await?;

        match existing_canon {
            None => {
                sqlx::query(
                    r#"UPDATE "DataStore"
                       SET "storeKey" = $2,
                           "providerResourceId" = $3,
                           "updatedAt" = now()
                       WHERE "_id" = $1"#,
                )
                .bind(legacy.id)
                .bind(&canon_key)
                .bind(&canon_provider_id)
                .execute(&mut *tx)
                .await?;
            }
            Some(tombstone) if tombstone.deleted_at.is_some() => {
                sqlx::query(r#"DELETE FROM "DataStore" WHERE "_id" = $1"#)
                    .bind(tombstone.id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query(
                    r#"UPDATE "DataStore"
                       SET "storeKey" = $2,
                           "providerResourceId" = $3,
                           "updatedAt" = now()
                       WHERE "_id" = $1"#,
                )
                .bind(legacy.id)
                .bind(&canon_key)
                .bind(&canon_provider_id)
                .execute(&mut *tx)
                .await?;
            }
            Some(canon) => {
                let legacy_rank = (
                    legacy.configuration_read_at.is_some(),
                    legacy.posture.as_ref().is_some_and(|p| !p.is_null()),
                    !legacy.is_archived,
                );
                let canon_rank = (
                    canon.configuration_read_at.is_some(),
                    canon.posture.as_ref().is_some_and(|p| !p.is_null()),
                    !canon.is_archived,
                );
                let (keeper_id, donor_id) = if legacy_rank > canon_rank {
                    (legacy.id, canon.id)
                } else {
                    (canon.id, legacy.id)
                };

                sqlx::query(
                    r#"UPDATE "DataStore" AS k
                       SET "cloudResourceId" = COALESCE(k."cloudResourceId", d."cloudResourceId"),
                           "cloudConnectionId" = COALESCE(k."cloudConnectionId", d."cloudConnectionId"),
                           "cloudAccountId" = COALESCE(k."cloudAccountId", d."cloudAccountId"),
                           "region" = COALESCE(NULLIF(k."region", ''), d."region"),
                           "cloudAccountNumber" = COALESCE(NULLIF(k."cloudAccountNumber", ''), d."cloudAccountNumber"),
                           "firstSeenAt" = LEAST(COALESCE(k."firstSeenAt", d."firstSeenAt"), COALESCE(d."firstSeenAt", k."firstSeenAt")),
                           "lastSeenAt" = GREATEST(COALESCE(k."lastSeenAt", d."lastSeenAt"), COALESCE(d."lastSeenAt", k."lastSeenAt")),
                           "sensitivityOverride" = COALESCE(k."sensitivityOverride", d."sensitivityOverride"),
                           "isPublicByDesign" = k."isPublicByDesign" OR d."isPublicByDesign",
                           "purpose" = COALESCE(NULLIF(k."purpose", ''), d."purpose"),
                           "retention" = COALESCE(NULLIF(k."retention", ''), d."retention"),
                           "contentScannedAt" = COALESCE(k."contentScannedAt", d."contentScannedAt"),
                           "contentScanStatus" = CASE WHEN k."contentScannedAt" IS NULL THEN COALESCE(k."contentScanStatus", d."contentScanStatus") ELSE k."contentScanStatus" END,
                           "contentScanState" = CASE WHEN k."contentScannedAt" IS NULL THEN COALESCE(k."contentScanState", d."contentScanState") ELSE k."contentScanState" END,
                           "updatedAt" = now()
                       FROM "DataStore" AS d
                       WHERE k."_id" = $1 AND d."_id" = $2"#,
                )
                .bind(keeper_id)
                .bind(donor_id)
                .execute(&mut *tx)
                .await?;

                sqlx::query(
                    r#"UPDATE "DataStoreFinding"
                       SET "dataStoreId" = $1, "updatedAt" = now()
                       WHERE "dataStoreId" = $2
                         AND "findingKey" NOT IN (
                             SELECT "findingKey" FROM "DataStoreFinding" WHERE "dataStoreId" = $1
                         )"#,
                )
                .bind(keeper_id)
                .bind(donor_id)
                .execute(&mut *tx)
                .await?;

                sqlx::query(
                    r#"UPDATE "DataSecurityIssue" AS i
                       SET "dataStoreId" = $1,
                           "issueKey" = $1::text || '|' || i."checkId",
                           "updatedAt" = now()
                       WHERE i."dataStoreId" = $2
                         AND i."deletedAt" IS NULL
                         AND NOT EXISTS (
                             SELECT 1 FROM "DataSecurityIssue" AS existing
                             WHERE existing."dataStoreId" = $1
                               AND existing."checkId" = i."checkId"
                         )
                         AND NOT EXISTS (
                             SELECT 1 FROM "DataSecurityIssue" AS existing_key
                             WHERE existing_key."projectId" = $3
                               AND existing_key."issueKey" = ($1::text || '|' || i."checkId")
                         )"#,
                )
                .bind(keeper_id)
                .bind(donor_id)
                .bind(project_id)
                .execute(&mut *tx)
                .await?;

                sqlx::query(
                    r#"UPDATE "DataStoreAccess"
                       SET "dataStoreId" = $1, "updatedAt" = now()
                       WHERE "dataStoreId" = $2
                         AND "accessKey" NOT IN (
                             SELECT "accessKey" FROM "DataStoreAccess" WHERE "dataStoreId" = $1
                         )"#,
                )
                .bind(keeper_id)
                .bind(donor_id)
                .execute(&mut *tx)
                .await?;

                sqlx::query(
                    r#"UPDATE "DataStoreOwnerTeam"
                       SET "dataStoreId" = $1, "updatedAt" = now()
                       WHERE "dataStoreId" = $2
                         AND "teamId" NOT IN (
                             SELECT "teamId" FROM "DataStoreOwnerTeam" WHERE "dataStoreId" = $1
                         )"#,
                )
                .bind(keeper_id)
                .bind(donor_id)
                .execute(&mut *tx)
                .await?;

                sqlx::query(
                    r#"UPDATE "DataStoreOwnerUser"
                       SET "dataStoreId" = $1, "updatedAt" = now()
                       WHERE "dataStoreId" = $2
                         AND "userId" NOT IN (
                             SELECT "userId" FROM "DataStoreOwnerUser" WHERE "dataStoreId" = $1
                         )"#,
                )
                .bind(keeper_id)
                .bind(donor_id)
                .execute(&mut *tx)
                .await?;

                sqlx::query(
                    r#"UPDATE "DataStoreLabel"
                       SET "dataStoreId" = $1
                       WHERE "dataStoreId" = $2
                         AND "labelId" NOT IN (
                             SELECT "labelId" FROM "DataStoreLabel" WHERE "dataStoreId" = $1
                         )"#,
                )
                .bind(keeper_id)
                .bind(donor_id)
                .execute(&mut *tx)
                .await?;

                sqlx::query(
                    r#"UPDATE "DataSecurityScan"
                       SET "dataStoreId" = $1, "updatedAt" = now()
                       WHERE "dataStoreId" = $2"#,
                )
                .bind(keeper_id)
                .bind(donor_id)
                .execute(&mut *tx)
                .await?;

                sqlx::query(
                    r#"UPDATE "DataStoreFeed"
                       SET "dataStoreId" = $1, "updatedAt" = now()
                       WHERE "dataStoreId" = $2"#,
                )
                .bind(keeper_id)
                .bind(donor_id)
                .execute(&mut *tx)
                .await?;

                sqlx::query(r#"DELETE FROM "DataStore" WHERE "_id" = $1"#)
                    .bind(donor_id)
                    .execute(&mut *tx)
                    .await?;

                sqlx::query(
                    r#"UPDATE "DataStore"
                       SET "storeKey" = $2,
                           "providerResourceId" = $3,
                           "findingCount" = (
                               SELECT COUNT(*)::int FROM "DataStoreFinding"
                               WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL
                           ),
                           "openIssueCount" = (
                               SELECT COUNT(*)::int FROM "DataSecurityIssue"
                               WHERE "dataStoreId" = $1 AND "status" = 'Open' AND "deletedAt" IS NULL
                           ),
                           "updatedAt" = now()
                       WHERE "_id" = $1"#,
                )
                .bind(keeper_id)
                .bind(&canon_key)
                .bind(&canon_provider_id)
                .execute(&mut *tx)
                .await?;
            }
        }

        tx.commit().await?;
        merged += 1;
    }

    Ok(merged)
}

/// `storeOfResource`: the store a data-store resource of the cloud inventory is.
fn store_of_resource(
    resource: &ResourceRow,
    accounts: &HashMap<(String, String), Uuid>,
    now: DateTime<Utc>,
) -> Option<DiscoveredStore> {
    let some = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let of_kind = kind_for_cloud_resource_type(resource.resource_type.as_deref()?)?;
    let raw_id =
        some(&resource.provider_resource_id).or_else(|| some(&resource.resource_identifier))?;
    let provider = some(&resource.provider)?;
    let id = canonical_provider_resource_id(&provider, of_kind, &raw_id);
    let account = resource.account.clone().unwrap_or_default();
    let name = some(&resource.name).unwrap_or_else(|| id.clone());
    let tags = resource
        .tags
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut columns = object(json!({
        "cloudResourceId": resource.id.to_string(),
        "providerResourceId": cut(&id, 500),
        "cloudAccountNumber": cut(&account, 100),
        "region": cut(resource.region.as_deref().unwrap_or_default(), 100),
        "environment": infer_environment(&name, &tags),
        "cloudTags": tags,
    }));
    if let Some(connection_id) = resource.connection_id {
        columns.insert(
            "cloudConnectionId".to_string(),
            json!(connection_id.to_string()),
        );
    }
    if let Some(account_id) = accounts.get(&(provider.clone(), account)) {
        columns.insert("cloudAccountId".to_string(), json!(account_id.to_string()));
    }
    if let Some(posture) = posture_from_inventory(
        of_kind,
        resource.properties.as_ref().and_then(Value::as_object),
        resource.inventoried_at.unwrap_or(now),
    ) {
        columns.insert("posture".to_string(), posture);
    }
    Some(DiscoveredStore {
        store_key: cloud_store_key(&provider, of_kind, &id),
        name,
        kind: of_kind,
        discovered_from: source::CLOUD_INVENTORY,
        columns,
        posture_is_full: false,
        configuration_read_at: None,
    })
}

/// A database server's id, name, engine and address.
type DatabaseServerRow = (Uuid, Option<String>, Option<String>, Option<String>);

/// `fromDatabaseServers`: every database server of the Database product.
async fn from_database_servers(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<DiscoveredStore>, sqlx::Error> {
    let servers: Vec<DatabaseServerRow> = sqlx::query_as(
        r#"SELECT "_id", "name", "dbSystem", "serverAddress" FROM "DatabaseServer"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "_id""#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok(servers
        .into_iter()
        .filter_map(|(id, name, system, address)| {
            let of_kind = kind_of_database_engine(system.as_deref().unwrap_or_default())?;
            let name = [name, address]
                .into_iter()
                .flatten()
                .find(|text| !text.is_empty())
                .unwrap_or_else(|| of_kind.to_string());
            Some(DiscoveredStore {
                store_key: database_server_store_key(&id.to_string()),
                kind: of_kind,
                discovered_from: source::DATABASE_PRODUCT,
                columns: object(json!({
                    "databaseServerId": id.to_string(),
                    "environment": infer_environment(&name, &Map::new()),
                })),
                name,
                posture_is_full: false,
                configuration_read_at: None,
            })
        })
        .collect())
}

/// `fromServiceMap`: databases on the service map that no other source covers, keyed by engine,
/// address and database name as the map names them.
async fn from_service_map(
    pool: &PgPool,
    project_id: Uuid,
    existing: &HashMap<String, KnownStore>,
    discovered: &[DiscoveredStore],
) -> Result<Vec<DiscoveredStore>, sqlx::Error> {
    let nodes: Vec<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "identifyingAttributes" FROM "InventoryItem"
           WHERE "projectId" = $1 AND "entityType" = 'database' AND "isArchived" = false
             AND "deletedAt" IS NULL ORDER BY "_id""#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    // Names other sources gave, in this sweep too: a database two of them find at once would be
    // two stores until the next sweep archived one. A store the map found is the node itself.
    let known: HashSet<String> = existing
        .values()
        .filter(|store| store.discovered_from != source::SERVICE_MAP)
        .map(KnownStore::name_at_source)
        .chain(discovered.iter().map(|store| store.name.as_str()))
        .map(str::to_lowercase)
        .collect();
    Ok(nodes
        .into_iter()
        .filter_map(|attributes| {
            let attributes = attributes?;
            let text = |key: &str| match attributes.get(key) {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Null) | None => String::new(),
                Some(other) => other.to_string(),
            };
            let (system, address) = (text("db.system.name"), text("server.address"));
            let namespace = Some(text("db.namespace")).filter(|name| !name.is_empty());
            let of_kind = kind_of_database_engine(&system)?;
            // A store another source already names this way is that store.
            if address.is_empty() || known.contains(&address.to_lowercase()) {
                return None;
            }
            let name = match &namespace {
                Some(namespace) => format!("{namespace} on {address}"),
                None => address.clone(),
            };
            Some(DiscoveredStore {
                store_key: traced_database_store_key(&system, &address, namespace.as_deref()),
                kind: of_kind,
                discovered_from: source::SERVICE_MAP,
                columns: object(json!({ "environment": infer_environment(&name, &Map::new()) })),
                name,
                posture_is_full: false,
                configuration_read_at: None,
            })
        })
        .collect())
}

/// What one discovery did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiscoveryResult {
    /// The stores its sources list.
    pub found: usize,
    /// The new ones.
    pub created: usize,
    /// The ones whose source no longer lists them.
    pub archived: usize,
}

/// `discoverProject`: every store the project's sources list, made or brought up to date, and
/// the ones they no longer list archived; the project's evaluation is queued when something
/// about them moved.
pub async fn discover_project(
    deps: &ExecutorDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<DiscoveryResult, String> {
    let failed = |error: sqlx::Error| error.to_string();
    let pool = &deps.pool;
    let dashboard = dashboard_of(deps);
    let discovery = Discovery {
        service: &deps.service,
        pool,
        dashboard: &dashboard,
        project_id,
        now,
    };
    let merged_gcp = merge_legacy_gcp_bucket_stores(pool, project_id)
        .await
        .map_err(failed)?;
    let mut discovered = from_cloud_inventory(pool, project_id, now)
        .await
        .map_err(failed)?;
    discovered.extend(
        from_database_servers(pool, project_id)
            .await
            .map_err(failed)?,
    );
    let existing = read_existing(pool, project_id).await.map_err(failed)?;
    let mut covered: HashSet<String> = discovered
        .iter()
        .map(|store| store.store_key.clone())
        .collect();
    // Databases seen only in traffic: the shadow data no source lists.
    let traced = from_service_map(pool, project_id, &existing, &discovered)
        .await
        .map_err(failed)?;
    for traced in traced {
        if covered.insert(traced.store_key.clone()) {
            discovered.push(traced);
        }
    }
    let not_seen_since = now - STORE_SEEN_REFRESH;
    let mut created = 0;
    let mut is_evaluation_due = merged_gcp > 0;
    // Stores found exactly as their rows say, not marked seen in the last hour.
    let mut seen: Vec<Uuid> = Vec::new();
    for store in &discovered {
        let row = existing.get(&store.store_key);
        // A run makes at most so many stores; the next makes the rest.
        if row.is_none() && created >= MAX_DISCOVERED {
            continue;
        }
        match discovery.upsert(store, row).await {
            Ok(recorded) => {
                created += usize::from(recorded.is_created);
                is_evaluation_due |= recorded.is_evaluation_due;
                if recorded.is_unchanged
                    && !is_seen_since(row.and_then(|row| row.last_seen_at), not_seen_since)
                {
                    seen.push(recorded.id);
                }
            }
            Err(error) => {
                tracing::error!(
                    "DataSecurity: could not record store {}: {error}",
                    store.store_key
                );
            }
        }
    }
    if let Err(error) = discovery.mark_seen(&seen, not_seen_since).await {
        tracing::error!(
            "DataSecurity: could not mark the stores of project {project_id} seen: {error}"
        );
    }
    let archived = discovery
        .archive_gone(&existing, &covered)
        .await
        .map_err(failed)?;
    // The stores OneUptime keeps for the project's security: nothing evaluates them.
    Declare {
        service: &deps.service,
        pool,
        clickhouse: deps.clickhouse.as_ref(),
        dashboard: &dashboard,
    }
    .project(project_id, now)
    .await;
    // A new store, a posture that moved or a store back: its checks run again. A store that is
    // gone leaves Entity Criticality.
    if is_evaluation_due || archived > 0 {
        queue_evaluation(pool, project_id).await;
    }
    Ok(DiscoveryResult {
        found: discovered.len(),
        created,
        archived,
    })
}

/// A store a cloud connection's data-security read found (`CloudDataStoreRead`).
#[derive(Debug, Clone, PartialEq)]
pub struct CloudStoreRead {
    /// Its kind.
    pub kind: &'static str,
    /// Its provider's own id.
    pub provider_resource_id: String,
    /// Its name.
    pub name: String,
    /// The account, subscription or project it is in.
    pub account_number: String,
    /// Its region; none when the read could not tell, and what is known of it stays.
    pub region: Option<String>,
    /// Its tags or labels; none when the read could not tell, and what is known of them stays.
    pub tags: Option<Map<String, Value>>,
    /// Its configuration's facts.
    pub posture: Map<String, Value>,
    /// Who can reach it.
    pub access: Vec<AccessEntry>,
    /// What the read could not ask about who can reach it.
    pub unread_access: UnreadAccess,
    /// Its size.
    pub size_in_bytes: Option<i64>,
    /// How many objects it holds.
    pub object_count: Option<i64>,
}

/// `storeOfRead`: the store a cloud data-security read found, as its row should say.
fn store_of_read(
    read: &CloudStoreRead,
    provider: &str,
    connection_id: Uuid,
    accounts: &HashMap<(String, String), Uuid>,
    now: DateTime<Utc>,
) -> DiscoveredStore {
    let mut posture = read.posture.clone();
    posture
        .entry("readAt".to_string())
        .or_insert_with(|| iso(now));
    if !read.unread_access.granted_via.is_empty() {
        note_read_in_part(&mut posture, ACCESS);
    }
    for principal_type in &read.unread_access.uses_of {
        note_read_in_part(&mut posture, &access_uses_of(principal_type));
    }
    let canonical_id =
        canonical_provider_resource_id(provider, read.kind, &read.provider_resource_id);
    let mut columns = object(json!({
        "providerResourceId": cut(&canonical_id, 500),
        "cloudAccountNumber": cut(&read.account_number, 100),
        "cloudConnectionId": connection_id.to_string(),
        "posture": posture,
        "environment": infer_environment(
            &read.name,
            read.tags.as_ref().unwrap_or(&Map::new()),
        ),
    }));
    let mut keep = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            columns.insert(key.to_string(), value);
        }
    };
    keep(
        "region",
        read.region.as_deref().map(|region| json!(cut(region, 100))),
    );
    keep("cloudTags", read.tags.clone().map(Value::Object));
    keep(
        "cloudAccountId",
        accounts
            .get(&(provider.to_string(), read.account_number.clone()))
            .map(|id| json!(id.to_string())),
    );
    keep("sizeInBytes", read.size_in_bytes.map(Value::from));
    keep("objectCount", read.object_count.map(Value::from));
    DiscoveredStore {
        store_key: cloud_store_key(provider, read.kind, &read.provider_resource_id),
        name: read.name.clone(),
        kind: read.kind,
        discovered_from: source::CLOUD_READ,
        columns,
        posture_is_full: true,
        configuration_read_at: Some(now),
    }
}

/// Who `read` found can reach the store it became.
fn found_access(store_id: Uuid, store: &DiscoveredStore, read: &CloudStoreRead) -> FoundAccess {
    let posture = Posture::of(store.columns.get("posture"));
    let is_not = |key: &str| posture.fact(key) == Fact::Is(false);
    FoundAccess {
        data_store_id: store_id,
        entries: read.access.clone(),
        unread: read.unread_access.clone(),
        is_whole: posture.is_whole(ACCESS),
        is_not_public: is_not("publicRead") && is_not("publicWrite"),
    }
}

/// `recordCloudReads`: what a cloud connection's data-security read found - each store's
/// posture, tags, size and access - written onto its row, made if inventory never listed it. A
/// read that found nothing new writes only when it was read. Returns how many stores' access
/// was recorded.
pub async fn record_cloud_reads(
    deps: &ExecutorDeps,
    project_id: Uuid,
    connection_id: Uuid,
    provider: &str,
    reads: &[CloudStoreRead],
    now: DateTime<Utc>,
) -> Result<usize, String> {
    let failed = |error: sqlx::Error| error.to_string();
    let pool = &deps.pool;
    let dashboard = dashboard_of(deps);
    let discovery = Discovery {
        service: &deps.service,
        pool,
        dashboard: &dashboard,
        project_id,
        now,
    };
    if provider == "gcp" {
        let _ = merge_legacy_gcp_bucket_stores(pool, project_id)
            .await
            .map_err(failed)?;
    }
    let accounts = account_ids(pool, project_id).await.map_err(failed)?;
    // One reading of each store: one a read lists twice is recorded as last listed.
    let found: BTreeMap<String, (DiscoveredStore, &CloudStoreRead)> = reads
        .iter()
        .take(MAX_DISCOVERED)
        .map(|read| {
            let store = store_of_read(read, provider, connection_id, &accounts, now);
            (store.store_key.clone(), (store, read))
        })
        .collect();
    let keys: Vec<String> = found.keys().cloned().collect();
    let existing = read_by_key(pool, project_id, &keys).await.map_err(failed)?;
    let mut recorded: Vec<FoundAccess> = Vec::new();
    // The stores found exactly as last time.
    let mut read_again: Vec<Uuid> = Vec::new();
    for (key, (store, read)) in &found {
        match discovery.upsert(store, existing.get(key)).await {
            Ok(outcome) => {
                if outcome.is_unchanged {
                    let read_at = store
                        .columns
                        .get("posture")
                        .and_then(|posture| posture.get("readAt"))
                        .cloned()
                        .unwrap_or_else(|| iso(now));
                    if let Err(error) =
                        mark_configuration_read(pool, project_id, outcome.id, now, &read_at).await
                    {
                        tracing::error!(
                            "DataSecurity: could not record the read of store {}: {error}",
                            outcome.id
                        );
                        continue;
                    }
                    read_again.push(outcome.id);
                }
                recorded.push(found_access(outcome.id, store, read));
            }
            Err(error) => {
                tracing::error!(
                    "DataSecurity: could not record the read of {}: {error}",
                    read.provider_resource_id
                );
            }
        }
    }
    let moved = ["configurationReadAt", "lastSeenAt"];
    (discovery.service)
        .announce_bookkeeping("DataStore", project_id, &read_again, &moved)
        .await;
    let synced = sync_read_access(pool, project_id, &recorded, now).await;
    queue_evaluation(pool, project_id).await;
    Ok(synced)
}

/// `DataStoreService.markConfigurationRead`: a store a read found exactly as last time - only
/// when its configuration was read, and it was seen, moves on.
async fn mark_configuration_read(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
    now: DateTime<Utc>,
    posture_read_at: &Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "DataStore"
           SET "configurationReadAt" = $3,
               "lastSeenAt" = GREATEST(COALESCE("lastSeenAt", $3), $3),
               "posture" = CASE
                 WHEN jsonb_typeof("posture") = 'object'
                   THEN jsonb_set("posture", '{readAt}', $4)
                 ELSE "posture"
               END
           WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(store_id)
    .bind(now)
    .bind(posture_read_at)
    .execute(pool)
    .await
    .map(drop)
}

/// `ensureTelemetryStore`: a service's telemetry store of one signal, made the first time it is
/// scanned. `None` for one that cannot be made: a service that was deleted before its first scan
/// gets no store.
pub async fn ensure_telemetry_store(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    owner: &TelemetryOwner<'_>,
    of_kind: &'static str,
    now: DateTime<Utc>,
) -> Result<Option<Uuid>, String> {
    let store_key = telemetry_store_key(&owner.id.to_string(), of_kind);
    let failed = |error: sqlx::Error| error.to_string();
    let find = || async {
        let found: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "DataStore"
               WHERE "projectId" = $1 AND "storeKey" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&store_key)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
        if let Some(id) = found {
            let store = StoreRow {
                service: Some(service),
                pool,
                id,
                project_id: Some(project_id),
            };
            let seen = json!({ "lastSeenAt": now, "isArchived": false });
            store.write(seen).await.map_err(failed)?;
        }
        Ok::<_, String>(found)
    };
    if let Some(found) = find().await? {
        return Ok(Some(found));
    }
    let table = find_table("DataStore").ok_or("the store table is unknown")?;
    let info = kind_info(of_kind);
    let mut row = object(json!({
        "projectId": project_id.to_string(),
        "storeKey": store_key,
        "name": cut(&format!("{} · {of_kind}", owner.name), 500),
        "kind": of_kind,
        "provider": info.map(|info| info.provider),
        "family": info.map(|info| info.family),
        "discoveredFrom": source::TELEMETRY,
        "environment": infer_environment(owner.name, &Map::new()),
        "firstSeenAt": iso(now),
        "lastSeenAt": iso(now),
    }));
    // Session replays belong to a RUM application, which is not a service.
    if of_kind != kind::TELEMETRY_SESSION_REPLAYS {
        row.insert("serviceId".to_string(), json!(owner.id.to_string()));
    }
    let made = service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await;
    // Another server may have made it first.
    let found = find().await?;
    if found.is_none() {
        tracing::warn!(
            %project_id,
            owner = %owner.id,
            kind = of_kind,
            error = %made.map_or_else(|error| error.to_string(), |_| "it was not saved".to_string()),
            "DataSecurity: could not record a telemetry store; it is left out of this scan"
        );
    }
    Ok(found)
}

/// The service - or, for session replays, the RUM application - a telemetry store belongs to.
#[derive(Debug, Clone, Copy)]
pub struct TelemetryOwner<'a> {
    /// Its id.
    pub id: Uuid,
    /// Its name.
    pub name: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn inventorys_properties_say_a_first_posture() {
        let properties = object(json!({
            "StorageEncrypted": "false",
            "PubliclyAccessible": true,
            "BackupRetentionPeriod": "0",
            "DeletionProtection": "maybe",
        }));
        let now = at("2026-12-17T08:00:00Z");
        assert_eq!(
            posture_from_inventory(kind::AWS_RDS_INSTANCE, Some(&properties), now),
            Some(json!({
                "readAt": "2026-12-17T08:00:00.000Z",
                "encryptedAtRest": false,
                "publicNetworkAccess": true,
                "deletionProtection": null,
                "backupRetentionDays": 0,
                "backupsEnabled": false,
            }))
        );
        assert_eq!(
            posture_from_inventory(kind::AWS_DYNAMODB_TABLE, Some(&Map::new()), now),
            Some(json!({ "readAt": "2026-12-17T08:00:00.000Z", "encryptedAtRest": true }))
        );
        assert_eq!(
            posture_from_inventory(kind::AWS_S3_BUCKET, Some(&properties), now),
            None
        );
        assert_eq!(
            posture_from_inventory(kind::AWS_RDS_INSTANCE, None, now),
            None
        );
    }

    fn known(row: Value) -> KnownStore {
        known_store(row).unwrap_or(KnownStore {
            id: Uuid::nil(),
            store_key: String::new(),
            discovered_from: String::new(),
            is_archived: false,
            last_seen_at: None,
            row: Map::new(),
        })
    }

    #[test]
    fn a_name_that_differs_from_the_sources_last_one_is_a_persons() {
        let store = DiscoveredStore {
            store_key: "k".to_string(),
            name: "orders-v2".to_string(),
            kind: kind::AWS_RDS_INSTANCE,
            discovered_from: source::CLOUD_INVENTORY,
            columns: Map::new(),
            posture_is_full: false,
            configuration_read_at: None,
        };
        let changes = |name: &str, at_source: Value| {
            let row = json!({
                "_id": Uuid::nil().to_string(), "storeKey": "k", "name": name,
                "nameAtSource": at_source,
            });
            Value::Object(store_changes(&store, &known(row)))
        };
        let followed = json!({ "name": "orders-v2", "nameAtSource": "orders-v2" });
        assert_eq!(changes("orders", json!("orders")), followed);
        // A row an older server made does not say what the source called it.
        assert_eq!(changes("orders", Value::Null), followed);
        assert_eq!(
            changes("Customer orders", json!("orders")),
            json!({ "nameAtSource": "orders-v2" })
        );
        assert_eq!(changes("Customer orders", json!("orders-v2")), json!({}));
    }

    #[test]
    fn a_persons_environment_and_a_reads_posture_are_kept() {
        let store = DiscoveredStore {
            store_key: "k".to_string(),
            name: "orders".to_string(),
            kind: kind::AWS_RDS_INSTANCE,
            discovered_from: source::CLOUD_INVENTORY,
            columns: object(json!({
                "environment": "Staging",
                "region": "eu-west-1",
                "posture": { "readAt": "2026-12-17T08:00:00.000Z", "encryptedAtRest": true },
            })),
            posture_is_full: false,
            configuration_read_at: None,
        };
        let row = |read_at: Value| {
            known(json!({
                "_id": Uuid::nil().to_string(),
                "storeKey": "k",
                "name": "orders",
                "nameAtSource": "orders",
                "environment": "Production",
                "region": "eu-west-1",
                "posture": { "readAt": "2026-12-01T08:00:00.000Z", "encryptedAtRest": false },
                "configurationReadAt": read_at,
                "discoveredFrom": "Cloud inventory",
            }))
        };
        assert!(store_changes(&store, &row(json!("2026-12-16T08:00:00+00:00"))).is_empty());
        let changed = store_changes(&store, &row(Value::Null));
        assert_eq!(changed.keys().collect::<Vec<_>>(), vec!["posture"]);
        let full = DiscoveredStore {
            posture_is_full: true,
            ..store
        };
        assert!(
            store_changes(&full, &row(json!("2026-12-16T08:00:00+00:00"))).contains_key("posture")
        );
    }
}
