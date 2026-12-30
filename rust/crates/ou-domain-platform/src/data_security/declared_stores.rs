//! The stores OneUptime keeps for a project's security, declared (Node's
//! `Server/Utils/DataSecurity/DeclaredDataStores.ts` and
//! `Types/DataSecurity/DeclaredDataStore.ts`, #10398, at `9d77202ce4e`).
//!
//! Security Events' events, the network flows a project's devices report and Security Events'
//! vaults hold addresses and users by design: a record of processing that left them out would be
//! incomplete exactly where an auditor asks. So each is a data store of the project - one row,
//! keyed by its kind - from the first time the project has such data until it has none left;
//! then it is archived, and comes back with the team's purpose and retention if the data does.
//!
//! Declared, never scanned: no check applies to them. A read that fails leaves the store as it
//! was. The vaults themselves are never asked: they are written while an enabled rule hashes
//! addresses, or users, in what Security Events reads, and kept until everything written then is
//! past their 30 days.

use super::feed::{write_store_event, StoreEvent};
use super::kinds::{declared_store_key, kind, kind_info, source, DECLARED_KINDS};
use super::posture::exposure;
use super::store_row::StoreRow;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_model_hooks::DashboardUrl;
use ou_telemetry::ttl_cache::TtlCache;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::LazyLock;
use std::time::Instant;
use uuid::Uuid;

/// How long after a vault was last written its store is kept: its 30 days, and a day for the
/// schedule.
const VAULT_STORE_KEPT_FOR: Duration = Duration::days(31);
/// How often a held store's `lastSeenAt` is written again
/// (`DECLARED_STORE_SEEN_REFRESH_IN_MS`).
const SEEN_REFRESH: Duration = Duration::hours(1);
/// How long a project is not declared again for its record (`DECLARE_ON_READ_INTERVAL_MS`).
const DECLARE_ON_READ_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);
/// The most projects this server remembers declaring (`MAX_CACHED_PROJECTS`).
const MAX_CACHED_PROJECTS: usize = 10_000;

/// The projects this server declared lately, for their record (`declaredRecently`).
static DECLARED_RECENTLY: LazyLock<Mutex<TtlCache<bool>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(MAX_CACHED_PROJECTS)));

/// What every declared store holds: an address, a user name and an email address are all
/// contact and identity data.
const DATA_CATEGORY: &str = "Contact and identity";
/// How sensitive that is.
const SENSITIVITY: &str = "Confidential";

/// What a declared store's retention counts from, and where it is set
/// (`DeclaredStoreRetentionBasis`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetentionBasis {
    /// The project's retention for security events (Settings, Telemetry).
    SecurityEvents,
    /// The table's own, from when a flow arrived.
    NetworkFlows,
    /// From when an address was last seen.
    AddressVault,
    /// From when a user was last seen.
    UserVault,
}

impl RetentionBasis {
    /// As the API says it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SecurityEvents => "security-events",
            Self::NetworkFlows => "network-flows",
            Self::AddressVault => "address-vault",
            Self::UserVault => "user-vault",
        }
    }

    /// The days the table keeps its data whatever the project says
    /// (`getFixedDeclaredRetentionInDays`): the flows' and the vaults' own. Security events keep
    /// the project's retention for them.
    pub fn fixed_days(self) -> Option<i64> {
        match self {
            // `NETWORK_FLOW_RETENTION_IN_DAYS`.
            Self::NetworkFlows => Some(30),
            // `SECURITY_ADDRESS_VAULT_RETENTION_IN_DAYS`, `SECURITY_USER_VAULT_RETENTION_IN_DAYS`.
            Self::AddressVault | Self::UserVault => Some(30),
            Self::SecurityEvents => None,
        }
    }
}

/// Who can read a declared store (`DeclaredStoreReaders`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readers {
    /// People and API keys holding one of its table's read permissions.
    Roles,
    /// Nobody: only Security Events' scans, inside OneUptime.
    SecurityEventsScansOnly,
}

impl Readers {
    /// As the API says it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Roles => "roles",
            Self::SecurityEventsScansOnly => "security-events-scans-only",
        }
    }
}

/// A store OneUptime declares (`DeclaredDataStoreInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeclaredStore {
    /// Its kind, which names it.
    pub kind: &'static str,
    /// What it holds by design.
    pub data_type_ids: &'static [&'static str],
    /// The columns that hold them, as the table names them.
    pub fields: &'static [&'static str],
    /// What its retention counts from.
    pub retention_basis: RetentionBasis,
    /// Who can read it.
    pub readers: Readers,
}

/// `DECLARED_DATA_STORES`.
pub const DECLARED_STORES: [DeclaredStore; 4] = [
    DeclaredStore {
        kind: kind::SECURITY_EVENTS,
        data_type_ids: &["ip-address", "username", "email-address"],
        fields: &[
            "principalIp",
            "targetIp",
            "principalUser",
            "targetUser",
            "observables",
        ],
        retention_basis: RetentionBasis::SecurityEvents,
        readers: Readers::Roles,
    },
    DeclaredStore {
        kind: kind::NETWORK_FLOWS,
        data_type_ids: &["ip-address"],
        fields: &["srcIp", "dstIp"],
        retention_basis: RetentionBasis::NetworkFlows,
        readers: Readers::Roles,
    },
    DeclaredStore {
        kind: kind::SECURITY_ADDRESS_VAULT,
        data_type_ids: &["ip-address"],
        fields: &["address"],
        retention_basis: RetentionBasis::AddressVault,
        readers: Readers::SecurityEventsScansOnly,
    },
    DeclaredStore {
        kind: kind::SECURITY_USER_VAULT,
        data_type_ids: &["username", "email-address"],
        fields: &["userValue"],
        retention_basis: RetentionBasis::UserVault,
        readers: Readers::SecurityEventsScansOnly,
    },
];

/// The store OneUptime declares of `store_kind` (`getDeclaredDataStore`); none for a store
/// Data Security's scans find.
pub fn declared_store(store_kind: &str) -> Option<&'static DeclaredStore> {
    DECLARED_STORES
        .iter()
        .find(|store| store.kind == store_kind)
}

/// What declaring a store did (`DeclaredStoreChange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclaredChange {
    /// Made the first time.
    Created,
    /// Its data is back.
    Restored,
    /// Kept up to date.
    Refreshed,
    /// The project holds none of its data.
    Archived,
    /// Nothing to do.
    Unchanged,
    /// Whether the project holds such data could not be read: left as it was.
    Unknown,
}

/// Where declaring reads and writes.
#[derive(Debug, Clone, Copy)]
pub struct Declare<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// The primary database.
    pub pool: &'a PgPool,
    /// The telemetry database.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// Where the dashboard is.
    pub dashboard: &'a DashboardUrl,
}

#[derive(Debug)]
struct DeclaredRow {
    id: Uuid,
    store_key: String,
    is_archived: bool,
    last_seen_at: Option<DateTime<Utc>>,
    data_type_ids: Option<Value>,
    data_categories: Option<Value>,
    sensitivity: Option<String>,
    exposure: Option<String>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for DeclaredRow {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("_id")?,
            store_key: row.try_get("storeKey")?,
            is_archived: row.try_get("isArchived")?,
            last_seen_at: row.try_get("lastSeenAt")?,
            data_type_ids: row.try_get("dataTypeIds")?,
            data_categories: row.try_get("dataCategories")?,
            sensitivity: row.try_get("sensitivity")?,
            exposure: row.try_get("exposure")?,
        })
    }
}

fn same_list(stored: Option<&Value>, wanted: &[&str]) -> bool {
    let stored: BTreeSet<&str> = stored
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    stored == wanted.iter().copied().collect()
}

impl Declare<'_> {
    /// `declareBeforeRead`: as [`Self::project`], for a reader of the record - at most once a
    /// minute a project on this server, and never in the way of the read.
    pub async fn before_read(&self, project_id: Uuid, now: DateTime<Utc>) {
        let key = project_id.to_string();
        {
            let mut declared = DECLARED_RECENTLY.lock();
            if declared.get(&key, Instant::now()).is_some() {
                return;
            }
            declared.set(&key, true, DECLARE_ON_READ_INTERVAL, Instant::now());
        }
        self.project(project_id, now).await;
    }

    /// `declareProject`: the project's stores declared as its data says. Never fails: a store
    /// that could not be declared is logged and left as it was.
    pub async fn project(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Vec<(&'static str, DeclaredChange)> {
        let rows: Result<Vec<DeclaredRow>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "_id", "storeKey", "isArchived", "lastSeenAt", "dataTypeIds",
                      "dataCategories", "sensitivity", "exposure"
               FROM "DataStore"
               WHERE "projectId" = $1 AND "kind" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(DECLARED_KINDS.map(str::to_string).to_vec())
        .fetch_all(self.pool)
        .await;
        let rows = match rows {
            Ok(rows) => rows,
            Err(error) => {
                tracing::error!("DataSecurity: could not read the declared stores of project {project_id}: {error}");
                return Vec::new();
            }
        };
        let mut changes = Vec::new();
        for info in &DECLARED_STORES {
            let store_key = declared_store_key(info.kind);
            let row = rows.iter().find(|row| row.store_key == store_key);
            let change = match self.declare(project_id, info, row, now).await {
                Ok(change) => change,
                Err(error) => {
                    tracing::error!(
                        "DataSecurity: could not declare the {} store of project {project_id}: {error}",
                        info.kind
                    );
                    DeclaredChange::Unknown
                }
            };
            changes.push((info.kind, change));
        }
        changes
    }

    async fn declare(
        &self,
        project_id: Uuid,
        info: &DeclaredStore,
        row: Option<&DeclaredRow>,
        now: DateTime<Utc>,
    ) -> Result<DeclaredChange, String> {
        let holds = match self.holds_data(project_id, info.kind).await {
            Ok(holds) => holds,
            Err(error) => {
                tracing::warn!("DataSecurity: could not read whether project {project_id} holds {}; its store is left as it was: {error}", info.kind);
                return Ok(DeclaredChange::Unknown);
            }
        };
        match (holds, row) {
            (true, Some(row)) => self.keep(project_id, info, row, now).await,
            (true, None) => self.create(project_id, info, now).await,
            (false, Some(row)) if !row.is_archived && is_past_its_data(info, row, now) => {
                self.archive(project_id, row.id).await
            }
            (false, _) => Ok(DeclaredChange::Unchanged),
        }
    }

    /// `holdsData`: whether the project holds data of a declared kind.
    async fn holds_data(&self, project_id: Uuid, of_kind: &str) -> Result<bool, String> {
        match of_kind {
            kind::SECURITY_EVENTS => self.has_rows(project_id, "SecurityEventItemV1").await,
            kind::NETWORK_FLOWS => self.has_rows(project_id, "NetworkFlowV1").await,
            kind::SECURITY_ADDRESS_VAULT => self.hashes(project_id, true).await,
            kind::SECURITY_USER_VAULT => self.hashes(project_id, false).await,
            _ => Ok(false),
        }
    }

    /// `existsBy`: whether the project has any row in an analytics table, reading none.
    async fn has_rows(&self, project_id: Uuid, table: &'static str) -> Result<bool, String> {
        let clickhouse = self
            .clickhouse
            .ok_or("the telemetry database is not reachable from this process")?;
        let mut statement =
            Statement::from_sql(format!("SELECT 1 AS found FROM {table} WHERE projectId = "));
        statement.push_param(ChParamType::String, project_id.to_string());
        statement.push_sql(" LIMIT 1");
        clickhouse
            .query_statement_json_values(&statement, &QuerySettings::background())
            .await
            .map(|rows| !rows.is_empty())
            .map_err(|error| error.to_string())
    }

    /// `isAddressVaultWritten` and `isUserVaultWritten`: whether ingest keeps the project's
    /// hashed addresses - or users, hashed by any other pattern - for Security Events: an
    /// enabled rule that hashes logs Security Events reads, or traces it follows its logs into.
    async fn hashes(&self, project_id: Uuid, addresses: bool) -> Result<bool, String> {
        sqlx::query_scalar(
            r#"WITH "reads" AS (
                 SELECT EXISTS (SELECT 1 FROM "SecurityLogSource"
                                WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL) AS "logs",
                        EXISTS (SELECT 1 FROM "SecurityTelemetrySource"
                                WHERE "projectId" = $1 AND "isEnabled" = true AND "kind" = 'traces'
                                  AND "deletedAt" IS NULL) AS "traces"
               )
               SELECT ("reads"."logs" AND EXISTS (
                         SELECT 1 FROM "LogScrubRule"
                         WHERE "projectId" = $1 AND "isEnabled" = true AND "scrubAction" = 'hash'
                           AND ("patternType" = 'ipAddress') = $2 AND "deletedAt" IS NULL))
                   OR (("reads"."traces" OR "reads"."logs") AND EXISTS (
                         SELECT 1 FROM "TraceScrubRule"
                         WHERE "projectId" = $1 AND "isEnabled" = true AND "scrubAction" = 'hash'
                           AND ("patternType" = 'ipAddress') = $2 AND "deletedAt" IS NULL))
               FROM "reads""#,
        )
        .bind(project_id)
        .bind(addresses)
        .fetch_one(self.pool)
        .await
        .map_err(|error| error.to_string())
    }

    async fn keep(
        &self,
        project_id: Uuid,
        info: &DeclaredStore,
        row: &DeclaredRow,
        now: DateTime<Utc>,
    ) -> Result<DeclaredChange, String> {
        // What it holds is OneUptime's to say, kept as the code says it now.
        let is_changed = row.is_archived
            || !same_list(row.data_type_ids.as_ref(), info.data_type_ids)
            || !same_list(row.data_categories.as_ref(), &[DATA_CATEGORY])
            || row.sensitivity.as_deref() != Some(SENSITIVITY)
            || row.exposure.as_deref() != Some(exposure::PRIVATE);
        if !is_changed && row.last_seen_at.is_some_and(|at| now - at < SEEN_REFRESH) {
            return Ok(DeclaredChange::Unchanged);
        }
        let holds = json!({
            "isArchived": false,
            "dataTypeIds": info.data_type_ids,
            "dataCategories": [DATA_CATEGORY],
            "sensitivity": SENSITIVITY,
            "exposure": exposure::PRIVATE,
            "lastSeenAt": now,
        });
        self.write(project_id, row.id, holds).await?;
        if !row.is_archived {
            return Ok(DeclaredChange::Refreshed);
        }
        // Its data is back: so is the store, with the team's purpose and retention.
        self.say(project_id, row.id, StoreEvent::Restored).await;
        Ok(DeclaredChange::Restored)
    }

    async fn archive(&self, project_id: Uuid, store_id: Uuid) -> Result<DeclaredChange, String> {
        let archived = json!({ "isArchived": true });
        self.write(project_id, store_id, archived).await?;
        self.say(
            project_id,
            store_id,
            StoreEvent::Archived {
                discovered_from: source::ONEUPTIME,
            },
        )
        .await;
        Ok(DeclaredChange::Archived)
    }

    async fn write(&self, project_id: Uuid, id: Uuid, columns: Value) -> Result<(), String> {
        StoreRow {
            service: Some(self.service),
            pool: self.pool,
            id,
            project_id: Some(project_id),
        }
        .write(columns)
        .await
        .map_err(|error| error.to_string())
    }

    async fn say(&self, project_id: Uuid, store_id: Uuid, event: StoreEvent<'_>) {
        write_store_event(
            self.service,
            self.pool,
            self.dashboard,
            project_id,
            store_id,
            event,
        )
        .await;
    }

    async fn create(
        &self,
        project_id: Uuid,
        info: &DeclaredStore,
        now: DateTime<Utc>,
    ) -> Result<DeclaredChange, String> {
        let table = find_table("DataStore").ok_or("the store table is unknown")?;
        let known = kind_info(info.kind);
        let store_key = declared_store_key(info.kind);
        let at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
        let row = json!({
            "projectId": project_id.to_string(),
            "storeKey": store_key,
            "name": info.kind,
            "kind": info.kind,
            "provider": known.map(|info| info.provider),
            "family": known.map(|info| info.family),
            "discoveredFrom": source::ONEUPTIME,
            "dataTypeIds": info.data_type_ids,
            "dataCategories": [DATA_CATEGORY],
            "sensitivity": SENSITIVITY,
            "exposure": exposure::PRIVATE,
            // Never scanned: nothing in it is read but by its own product.
            "isContentScanEnabled": false,
            "firstSeenAt": at,
            "lastSeenAt": at,
        });
        let Value::Object(row) = row else {
            return Err("a store is an object".to_string());
        };
        let Err(error) = self
            .service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await
        else {
            return Ok(DeclaredChange::Created);
        };
        // Another server declared it first - or it could not be made at all.
        let raced: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "DataStore"
               WHERE "projectId" = $1 AND "storeKey" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&store_key)
        .fetch_optional(self.pool)
        .await
        .map_err(|error| error.to_string())?;
        match raced {
            Some(_) => Ok(DeclaredChange::Unchanged),
            None => Err(error.to_string()),
        }
    }
}

/// `isPastItsData`: whether a store that holds nothing now has no data left - at once for the
/// tables that were asked, and for a vault once everything written while it was last declared is
/// past its retention.
fn is_past_its_data(info: &DeclaredStore, row: &DeclaredRow, now: DateTime<Utc>) -> bool {
    let is_vault = matches!(
        info.kind,
        kind::SECURITY_ADDRESS_VAULT | kind::SECURITY_USER_VAULT
    );
    !is_vault
        || row
            .last_seen_at
            .is_none_or(|at| at + VAULT_STORE_KEPT_FOR <= now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vaults_store_is_kept_until_its_addresses_are_past_their_retention() {
        let now = DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default();
        let row = |days: i64| DeclaredRow {
            id: Uuid::nil(),
            store_key: String::new(),
            is_archived: false,
            last_seen_at: Some(now - Duration::days(days)),
            data_type_ids: None,
            data_categories: None,
            sensitivity: None,
            exposure: None,
        };
        let [events, _, vault, _] = DECLARED_STORES;
        assert!(is_past_its_data(&events, &row(0), now));
        assert!(!is_past_its_data(&vault, &row(30), now));
        assert!(is_past_its_data(&vault, &row(31), now));
    }

    #[test]
    fn lists_are_the_same_in_any_order() {
        assert!(same_list(Some(&json!(["b", "a"])), &["a", "b"]));
        assert!(!same_list(Some(&json!(["a"])), &["a", "b"]));
        assert!(!same_list(None, &["a"]));
    }

    #[tokio::test]
    async fn create_handles_insert_refusal_and_concurrent_race(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'DeclaredTest', $2, NOW(), NOW())"#,
        )
        .bind(project)
        .bind(format!("decl-{}", project.simple()))
        .execute(&pool)
        .await?;

        let service = PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let dashboard = DashboardUrl::from_env(&ou_config::EnvSource::default());
        let stores = Declare {
            service: &service,
            pool: &pool,
            clickhouse: None,
            dashboard: &dashboard,
        };
        let info = DECLARED_STORES[0];
        let now = Utc::now();

        // Missing project FK refuses insert with no existing row -> Err.
        let failed = stores.create(Uuid::new_v4(), &info, now).await;
        assert!(failed.is_err(), "expected create failure, got {failed:?}");

        // First create succeeds; a second create that hits a unique/insert refusal while the
        // row already exists returns Ok(DeclaredChange::Unchanged).
        let created = stores.create(project, &info, now).await;
        assert_eq!(created, Ok(DeclaredChange::Created));
        sqlx::raw_sql(
            r#"CREATE OR REPLACE FUNCTION refuse_dup_store() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN RAISE EXCEPTION 'duplicate store' USING ERRCODE = '23505'; END $$;
               CREATE TRIGGER refuse_dup_store BEFORE INSERT ON "DataStore"
               FOR EACH ROW EXECUTE FUNCTION refuse_dup_store();"#,
        )
        .execute(&pool)
        .await?;
        let raced = stores.create(project, &info, now).await;
        assert_eq!(raced, Ok(DeclaredChange::Unchanged));
        Ok(())
    }
}
