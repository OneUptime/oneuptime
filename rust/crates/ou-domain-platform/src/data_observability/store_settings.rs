//! A database's whole life in Data Observability (Node's `DataObservabilityStoreSettings.ts` and
//! the connect and bucket routes of `DataObservabilityAPI.ts`, at `9d77202ce4e`).
//!
//! A database here is Data Security's data store: one row, two products. Data Observability reads
//! it as OneUptime - a store is readable by the Security tiers only - and changes it through its
//! own routes, so whoever runs Data Observability manages the databases they connected without
//! being given Data Security, and never takes from Data Security what Data Security relies on:
//!
//! - Settings say how the database is reached, never its connection string: only whether one is
//!   saved, what else uses it, and what the caller may change.
//! - Changing how it is reached writes what Data Observability reads it with. While Data Security
//!   samples the database's content, it samples with that same connection, so then only someone
//!   who may edit Data Security's stores changes it, through Data Security's own path. A Database
//!   Agent never touches that connection, so it is open to them either way.
//! - Removing it stops reading it and forgets what Data Observability kept of it - its tables,
//!   their checks and history, its warehouse jobs - and Data Security keeps the store, its
//!   connection and everything its scans found. Connecting it again starts afresh.
//! - Deleting it removes it from OneUptime, Data Security's part with it. So while Data Security
//!   relies on it, only someone who may delete Data Security's stores deletes it, through Data
//!   Security's own delete.
//!
//! A caller reads and changes only the databases they reach ([`DatabaseReach`]): any other answers
//! as one the project does not have. Removing or deleting one takes every table of it along, so
//! it asks for grants that reach each of them.
//!
//! Each change is recorded in the audit log as the person who made it.

use crate::caller_guard::caller_holds_any;
use crate::data_observability::collection::{
    queue_collections, DueStoreCollection, OBJECT_STORE_KINDS,
};
use crate::data_observability::database_agent_state::{
    agent_state_for_store, read_agents_by_server,
};
use crate::data_observability::database_agents::database_agent_engine_of_kind;
use crate::data_observability::dataverse_tables::{
    normalize_watched_dataverse_tables, read_watched_dataverse_tables, tables_named_in_connection,
};
use crate::data_observability::js::js_trim;
use crate::data_observability::read_scope::{
    db, is_refusal, iso, query, table, DatabaseReach, DatabaseUse,
};
use crate::data_observability::stores::{alert_monitor_count_by_store, text_or_none, Collector};
use crate::data_security::kinds::{kind, kind_info, provider};
use chrono::{DateTime, Utc};
use ou_database_agent::js::{is_js_uuid, utf16_len};
use ou_database_agent::probe_variable::{is_valid_probe_connection_variable, NAMES_A_PROBE_READS};
use ou_database_agent::work::{database_agent_engine_of_system, is_database_agent_database_name};
use ou_db_pg::data_store_kinds::DATA_OBSERVABILITY_KINDS;
use ou_db_pg::{DbError, DeleteBy, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// How Data Security names a store connected from Data Observability.
pub const DATA_OBSERVABILITY_FOUND_FROM: &str = "Data Observability";
/// How Data Security names a store someone added by hand, there or - before it said so - here.
const ADDED_BY_HAND: &str = "Manual";
/// Why a connection Data Security samples with stays as it is.
pub const CONNECTION_CHANGE_REFUSAL: &str = "Data Security samples this database's content with its connection, so only someone who may edit Data Security's data stores can change it. Read it through a Database Agent instead, which leaves Data Security's connection as it is.";
/// Why a database Data Security relies on is not deleted.
pub const DELETE_REFUSAL: &str = "Data Security relies on this database, so only someone who may delete Data Security's data stores can delete it. Remove it from Data Observability instead, or ask one of them.";
/// Why a database holding tables the caller's grants do not reach is neither removed nor deleted.
pub const TABLES_OUT_OF_REACH_REFUSAL: &str = "Removing or deleting this database takes every one of its tables with it, and your permission does not reach all of them. Ask someone whose permission does.";
/// What a database that is not the project's, or not one read here, answers.
pub const DATABASE_NOT_FOUND: &str = "Database not found.";
/// What a connection with no way in answers.
pub const NO_WAY_IN: &str = "Give a connection string, choose a probe that holds one in an environment variable, or choose a Database Agent that reaches the database.";
const NAME_IT: &str = "Give the database a name.";
const CHOOSE_A_PROBE: &str =
    "Choose one of this project's own probes: a global probe never reads a customer's database.";
const AGENT_READS_TWO_ENGINES: &str = "A Database Agent reads PostgreSQL and MySQL databases for Data Observability. Choose OneUptime or a probe for this one.";
const NAME_THE_DATABASE: &str = "Name the database on that server the agent reads, as the server names it: at most 64 characters, with no slash.";
/// The longest name a database is given.
const MAX_NAME_LENGTH: usize = 500;

fn refuse<T>(why: impl Into<String>) -> Result<T, DbError> {
    Err(DbError::BadData(why.into()))
}

fn name_the_variable() -> String {
    format!("Name the probe's environment variable that holds the connection string: {NAMES_A_PROBE_READS}")
}

/// Who changes a database, and where the change is written.
#[derive(Debug)]
pub struct StoreDesk<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// The database.
    pub pool: &'a PgPool,
    /// The project.
    pub project_id: Uuid,
    /// The caller.
    pub props: &'a InteractionProps,
    /// The databases the caller reaches.
    pub databases: DatabaseReach<'a>,
    /// The secrets a saved connection string is read with.
    pub secrets: (&'a str, Option<&'a str>),
    /// Now.
    pub now: DateTime<Utc>,
}

/// A store, as its settings and each change of it read it.
#[derive(Debug, Clone)]
struct Store {
    id: Uuid,
    name: String,
    kind: String,
    discovered_from: Option<String>,
    has_author: bool,
    is_watched: bool,
    is_content_scan_enabled: bool,
    connection_string: Option<String>,
    scan_probe_id: Option<Uuid>,
    probe_name: Option<String>,
    probe_connection_variable: Option<String>,
    database_server_id: Option<Uuid>,
    database_name: Option<String>,
    finding_count: i32,
    has_record_of_processing: bool,
    watched_tables: Option<Value>,
}

impl Store {
    fn collector(&self) -> Collector {
        Collector::of(self.database_server_id, self.scan_probe_id)
    }

    /// Whether Data Security samples the store's content, and so reads it with its connection:
    /// content scanning on, for a kind Data Security samples through a connection of its own - a
    /// database the customer runs (`isContentSampledThroughConnection`).
    fn is_sampled(&self) -> bool {
        self.is_content_scan_enabled
            && kind_info(&self.kind).is_some_and(|info| {
                info.content_scannable && info.provider == provider::SELF_MANAGED
            })
    }

    /// Whether Data Observability added the store: connected from here, or - before connecting
    /// said so - added by OneUptime by hand with nobody's name on it
    /// (`isAddedByDataObservability`).
    fn is_added_here(&self) -> bool {
        match self.discovered_from.as_deref() {
            Some(DATA_OBSERVABILITY_FOUND_FROM) => true,
            Some(ADDED_BY_HAND) => !self.has_author,
            _ => false,
        }
    }
}

/// What else uses a store: what Remove and Delete each take with it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Uses {
    tables: i64,
    checks: i64,
    monitors: u64,
    issues: i64,
    scans: i64,
    owners: i64,
}

/// Whether Data Security relies on the store: it found or added it, samples it, or holds
/// something of it (`isDataSecurityRelyingOn`).
fn is_relied_on(store: &Store, uses: &Uses) -> bool {
    !store.is_added_here()
        || store.is_sampled()
        || store.finding_count > 0
        || uses.issues > 0
        || uses.scans > 0
        || uses.owners > 0
        || store.has_record_of_processing
}

/// The way in a change asks for, read and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
enum WayInAskedFor {
    OneUptime {
        connection_string: Option<String>,
    },
    Probe {
        probe_id: Uuid,
        variable: String,
    },
    DatabaseAgent {
        server_id: Uuid,
        database_name: Option<String>,
    },
}

impl WayInAskedFor {
    const fn collector(&self) -> Collector {
        match self {
            Self::OneUptime { .. } => Collector::OneUptime,
            Self::Probe { .. } => Collector::Probe,
            Self::DatabaseAgent { .. } => Collector::DatabaseAgent,
        }
    }
}

/// What a new way in writes of the connection the store shares with Data Security: the string,
/// the probe and its variable, and only what changes. A Database Agent writes none of it, but a
/// saved connection string Data Security does not sample with is deleted, so OneUptime keeps no
/// login it no longer uses (`getSharedChanges`).
fn shared_changes(store: &Store, asked: &WayInAskedFor) -> Map<String, Value> {
    let mut changes = Map::new();
    let has_connection = store.connection_string.is_some();
    match asked {
        WayInAskedFor::OneUptime { connection_string } => {
            if let Some(connection) = connection_string {
                changes.insert("connectionString".to_string(), json!(connection));
            }
            if store.scan_probe_id.is_some() {
                changes.insert("scanProbeId".to_string(), Value::Null);
            }
            if store.probe_connection_variable.is_some() {
                changes.insert("probeConnectionVariable".to_string(), Value::Null);
            }
        }
        WayInAskedFor::Probe { probe_id, variable } => {
            if store.scan_probe_id != Some(*probe_id) {
                changes.insert("scanProbeId".to_string(), json!(probe_id.to_string()));
            }
            if store.probe_connection_variable.as_deref() != Some(variable) {
                changes.insert("probeConnectionVariable".to_string(), json!(variable));
            }
            // The probe holds it now: none stays saved in OneUptime.
            if has_connection {
                changes.insert("connectionString".to_string(), Value::Null);
            }
        }
        WayInAskedFor::DatabaseAgent { .. } => {
            if has_connection && !store.is_sampled() {
                changes.insert("connectionString".to_string(), Value::Null);
            }
        }
    }
    changes
}

impl StoreDesk<'_> {
    fn root(&self) -> InteractionProps {
        InteractionProps::root()
    }

    /// What OneUptime writes of a store itself, for the caller, who the audit log says changed it.
    async fn write_columns(&self, id: Uuid, data: Map<String, Value>) -> Result<(), DbError> {
        let store = (id, self.project_id);
        self.service
            .update_columns_as_change_by(table("DataStore")?, store, data, &[], self.props)
            .await?;
        Ok(())
    }

    async fn collect_now(&self, data_store_id: Uuid) {
        queue_collections(
            self.pool,
            &[DueStoreCollection {
                project_id: self.project_id,
                data_store_id,
            }],
        )
        .await;
    }

    /// Whether the caller may connect databases to Data Observability (`mayConnect`).
    fn may_connect(&self) -> bool {
        self.props.is_root
            || self.props.is_master_admin
            || caller_holds_any(self.props, crate::security_data::DATA_OBSERVABILITY_CONNECT)
    }

    /// Whether the caller may change this data store as Data Security's: decided on the store's
    /// own row, as an update or a delete of it through the API is (`mayDataSecurity`). Holding
    /// the permission for some stores is no permission for this one.
    async fn may_data_security(&self, id: Uuid, is_delete: bool) -> Result<bool, DbError> {
        if self.props.is_root || self.props.is_master_admin {
            return Ok(true);
        }
        let store = table("DataStore")?;
        let select = query([("_id", json!(true))]);
        let found = if is_delete {
            self.service
                .find_one_deletable_by_id(store, id, &select, self.props)
                .await
        } else {
            self.service
                .find_one_updatable_by_id(store, id, &select, self.props)
                .await
        };
        match found {
            Ok(row) => Ok(row.is_some()),
            Err(error) if is_refusal(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Refuses to remove or delete a database whose tables the caller's grants do not all reach.
    async fn assert_reaches_every_table(&self, id: Uuid) -> Result<(), DbError> {
        if self.databases.reaches_every_table_of(id).await? {
            Ok(())
        } else {
            Err(DbError::NotAuthorized(
                TABLES_OUT_OF_REACH_REFUSAL.to_string(),
            ))
        }
    }

    /// The store a route names, of the project, that Data Observability reads and has not removed
    /// (`readStore`), when the caller reaches it to do this with it.
    async fn store(&self, id: Uuid, to: DatabaseUse) -> Result<Store, DbError> {
        if !self.databases.reaches(id, to).await? {
            return refuse(DATABASE_NOT_FOUND);
        }
        let kinds: Vec<String> = DATA_OBSERVABILITY_KINDS
            .iter()
            .chain(OBJECT_STORE_KINDS.iter())
            .map(|kind| (*kind).to_string())
            .collect();
        let row = sqlx::query(
            r#"SELECT s."_id", s."name", s."kind", s."discoveredFrom", s."createdByUserId",
                      s."isTableHealthEnabled", s."isContentScanEnabled", s."connectionString",
                      s."scanProbeId", p."name" AS "probeName", s."probeConnectionVariable",
                      s."tableHealthDatabaseServerId", s."tableHealthDatabaseName",
                      s."findingCount", s."purpose", s."retention", s."legalBasis",
                      s."dataSubjects", s."watchedTables"
               FROM "DataStore" s
               LEFT JOIN "Probe" p ON p."_id" = s."scanProbeId" AND p."deletedAt" IS NULL
               WHERE s."_id" = $1 AND s."projectId" = $2 AND s."kind" = ANY($3)
                 AND s."tableHealthRemovedAt" IS NULL AND s."deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(&kinds)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        let Some(row) = row else {
            return refuse(DATABASE_NOT_FOUND);
        };
        let text = |column: &str| -> Result<Option<String>, DbError> {
            Ok(row
                .try_get::<Option<String>, _>(column)
                .map_err(db)?
                .filter(|text| !text.is_empty()))
        };
        let has_words = |column: &str| -> Result<bool, DbError> {
            Ok(text(column)?.is_some_and(|text| !js_trim(&text).is_empty()))
        };
        let data_subjects: Option<Value> = row.try_get("dataSubjects").map_err(db)?;
        Ok(Store {
            id,
            name: text("name")?.unwrap_or_default(),
            kind: text("kind")?.unwrap_or_default(),
            discovered_from: text("discoveredFrom")?,
            has_author: row
                .try_get::<Option<Uuid>, _>("createdByUserId")
                .map_err(db)?
                .is_some(),
            is_watched: row
                .try_get::<Option<bool>, _>("isTableHealthEnabled")
                .map_err(db)?
                .unwrap_or(true),
            is_content_scan_enabled: row
                .try_get::<Option<bool>, _>("isContentScanEnabled")
                .map_err(db)?
                .unwrap_or(false),
            connection_string: text("connectionString")?,
            scan_probe_id: row.try_get("scanProbeId").map_err(db)?,
            probe_name: row.try_get("probeName").map_err(db)?,
            probe_connection_variable: text("probeConnectionVariable")?,
            database_server_id: row.try_get("tableHealthDatabaseServerId").map_err(db)?,
            database_name: text("tableHealthDatabaseName")?,
            finding_count: row
                .try_get::<Option<i32>, _>("findingCount")
                .map_err(db)?
                .unwrap_or(0),
            has_record_of_processing: has_words("purpose")?
                || has_words("retention")?
                || text("legalBasis")?.is_some()
                || data_subjects
                    .as_ref()
                    .and_then(Value::as_array)
                    .is_some_and(|subjects| !subjects.is_empty()),
            watched_tables: row.try_get("watchedTables").map_err(db)?,
        })
    }

    /// What else uses the store (`readUses`).
    async fn uses(&self, id: Uuid) -> Result<Uses, DbError> {
        let row = sqlx::query(
            r#"SELECT
                 (SELECT COUNT(*) FROM "DataAsset" WHERE "projectId" = $1 AND "dataStoreId" = $2
                    AND "isDropped" = false AND "deletedAt" IS NULL) AS "tables",
                 (SELECT COUNT(*) FROM "DataCheck" WHERE "projectId" = $1 AND "dataStoreId" = $2
                    AND "deletedAt" IS NULL) AS "checks",
                 (SELECT COUNT(*) FROM "DataSecurityIssue" WHERE "projectId" = $1
                    AND "dataStoreId" = $2 AND "deletedAt" IS NULL) AS "issues",
                 (SELECT COUNT(*) FROM "DataSecurityScan" WHERE "projectId" = $1
                    AND "dataStoreId" = $2 AND "deletedAt" IS NULL) AS "scans",
                 (SELECT COUNT(*) FROM "DataStoreOwnerUser" WHERE "projectId" = $1
                    AND "dataStoreId" = $2 AND "deletedAt" IS NULL)
                 + (SELECT COUNT(*) FROM "DataStoreOwnerTeam" WHERE "projectId" = $1
                    AND "dataStoreId" = $2 AND "deletedAt" IS NULL) AS "owners""#,
        )
        .bind(self.project_id)
        .bind(id)
        .fetch_one(self.pool)
        .await
        .map_err(db)?;
        let monitors = alert_monitor_count_by_store(self.pool, self.project_id).await;
        Ok(Uses {
            tables: row.try_get("tables").map_err(db)?,
            checks: row.try_get("checks").map_err(db)?,
            monitors: monitors.get(&id).copied().unwrap_or(0),
            issues: row.try_get("issues").map_err(db)?,
            scans: row.try_get("scans").map_err(db)?,
            owners: row.try_get("owners").map_err(db)?,
        })
    }

    /// How the store is reached, never with its connection string (`readConnection`).
    async fn connection(&self, store: &Store) -> Result<Value, DbError> {
        let collector = store.collector();
        let agents = read_agents_by_server(
            self.pool,
            self.project_id,
            store.database_server_id.as_slice(),
            self.now,
        )
        .await
        .map_err(db)?;
        let agent = store.database_server_id.and_then(|id| agents.get(&id));
        Ok(json!({
            "collector": collector.as_str(),
            "hasConnectionString": store.connection_string.is_some(),
            "probe": store.scan_probe_id.zip(store.probe_name.as_deref()).map(|(id, name)| {
                json!({ "id": id.to_string(), "name": name })
            }),
            "probeConnectionVariable": store.probe_connection_variable,
            "databaseServer": agent.map(|agent| {
                json!({ "id": agent.database_server_id.to_string(), "name": agent.name })
            }),
            "databaseName": store.database_name,
            "agentState": (collector == Collector::DatabaseAgent).then(|| {
                agent_state_for_store(agent, Some(&store.kind), store.database_name.as_deref())
                    .as_str()
            }),
        }))
    }

    /// A Dataverse environment's tables named to watch: on the Settings page, and in the
    /// connection string OneUptime's workers read it with - only the names, never anything else
    /// of it (`readDataverseTablesOfStore`). None for any other database, whose tables are all
    /// watched.
    fn dataverse_tables(&self, store: &Store) -> Value {
        if store.kind != kind::DATAVERSE {
            return Value::Null;
        }
        let named = store
            .connection_string
            .as_deref()
            .filter(|_| store.collector() == Collector::OneUptime)
            .and_then(|stored| {
                let (secret, previous) = self.secrets;
                ou_crypto::decrypt_with_rotation(stored, secret, previous).ok()
            })
            // A connection that cannot be read fails its collection, which says why.
            .and_then(|connection| tables_named_in_connection(&connection).ok())
            .unwrap_or_default();
        json!({
            "watched": read_watched_dataverse_tables(store.watched_tables.as_ref()),
            "namedInConnection": named,
        })
    }

    /// A database's settings, as its Settings page shows them (`read`).
    pub async fn settings(&self, id: Uuid) -> Result<Value, DbError> {
        let store = self.store(id, DatabaseUse::Read).await?;
        let uses = self.uses(id).await?;
        let is_relied_on = is_relied_on(&store, &uses);
        let can_edit =
            self.may_connect() && self.databases.reaches(id, DatabaseUse::Connect).await?;
        let refusal = if !can_edit {
            Some("NotPermitted")
        } else if !self.databases.reaches_every_table_of(id).await? {
            Some("TablesOutOfReach")
        } else {
            None
        };
        let may_change_connection =
            !(can_edit && store.is_sampled()) || self.may_data_security(id, false).await?;
        let may_delete = !(can_edit && is_relied_on) || self.may_data_security(id, true).await?;
        Ok(json!({
            "dataStoreId": store.id.to_string(),
            "name": store.name,
            "kind": store.kind,
            "isTableHealthEnabled": store.is_watched,
            "connection": self.connection(&store).await?,
            "uses": {
                "tableCount": uses.tables,
                "checkCount": uses.checks,
                "monitorCount": uses.monitors,
                "isContentScanned": store.is_sampled(),
                "findingCount": store.finding_count,
                "issueCount": uses.issues,
                "scanCount": uses.scans,
                "ownerCount": uses.owners,
                "hasRecordOfProcessing": store.has_record_of_processing,
                "foundFrom": store.discovered_from,
            },
            "isDataSecurityRelyingOnIt": is_relied_on,
            "canEdit": can_edit,
            "connectionRefusal": (!may_change_connection).then_some("DataSecuritySamplesIt"),
            "canRemove": refusal.is_none(),
            "removeRefusal": refusal,
            "deleteRefusal": refusal.or((!may_delete).then_some("DataSecurityReliesOnIt")),
            "dataverseTables": self.dataverse_tables(&store),
        }))
    }

    /// The project's own probe `probe_id` names, refused for a global one: a global probe never
    /// reads a customer's database.
    async fn probe(&self, probe_id: &str) -> Result<Option<Uuid>, DbError> {
        let Some(id) = Some(probe_id)
            .filter(|id| is_js_uuid(id))
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            return Ok(None);
        };
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "Probe"
               WHERE "_id" = $1 AND "projectId" = $2 AND "isGlobalProbe" = false
                 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(self.project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)
    }

    /// A Database Agent chosen for a database: a database server of the project, of the engine the
    /// database is, and the database's name on it - or none on MySQL to watch every database on
    /// that server (`readAgentChoice`). Whether its agent can read it yet is the database's
    /// page's to say: the choice stands while its owner turns Data Observability on.
    async fn agent_choice(
        &self,
        kind: &str,
        server_id: Option<&Value>,
        database_name: Option<&Value>,
    ) -> Result<WayInAskedFor, DbError> {
        let Some(engine) = database_agent_engine_of_kind(Some(kind)) else {
            return refuse(AGENT_READS_TWO_ENGINES);
        };
        let server: Option<(Uuid, Option<String>)> = match server_id
            .and_then(Value::as_str)
            .filter(|id| is_js_uuid(id))
            .and_then(|id| Uuid::parse_str(id).ok())
        {
            Some(id) => sqlx::query_as(
                r#"SELECT "_id", "dbSystem" FROM "DatabaseServer"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "isArchived" = false
                     AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(self.project_id)
            .fetch_optional(self.pool)
            .await
            .map_err(db)?,
            None => None,
        };
        let told = match &server {
            Some((id, _)) => {
                let servers = [*id];
                self.databases
                    .readable_servers(self.pool, &servers)
                    .await?
                    .is_none_or(|told| told.contains(id))
            }
            None => false,
        };
        let Some((server_id, system)) = server.filter(|_| told) else {
            return refuse("Choose the database server whose Database Agent reads this database.");
        };
        if database_agent_engine_of_system(system.as_deref()).is_some_and(|of| of != engine) {
            return refuse("That Database Agent reads another engine: choose the agent of the server this database is on.");
        }
        let database_name = match database_name {
            None | Some(Value::Null) => None,
            Some(Value::String(name)) => text_or_none(Some(js_trim(name))).map(str::to_string),
            Some(_) => return refuse(NAME_THE_DATABASE),
        };
        match &database_name {
            None if !engine.supports_server_wide() => return refuse(NAME_THE_DATABASE),
            Some(name) if !is_database_agent_database_name(name) => {
                return refuse(NAME_THE_DATABASE)
            }
            _ => {}
        }
        Ok(WayInAskedFor::DatabaseAgent {
            server_id,
            database_name,
        })
    }

    /// A new way in, read and checked (`readConnectionChange`).
    async fn way_in_asked_for(
        &self,
        store: &Store,
        value: &Value,
    ) -> Result<WayInAskedFor, DbError> {
        let Some(value) = value.as_object() else {
            return refuse("Say how Data Observability reaches it.");
        };
        if !DATA_OBSERVABILITY_KINDS.contains(&store.kind.as_str()) {
            return refuse("This database is read through the cloud connection that found it.");
        }
        match value.get("collector").and_then(Value::as_str) {
            Some("OneUptime") => {
                let connection_string = value
                    .get("connectionString")
                    .and_then(Value::as_str)
                    .map(js_trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_string);
                if connection_string.is_none() && store.connection_string.is_none() {
                    return refuse("Give the connection string OneUptime reads the database with.");
                }
                Ok(WayInAskedFor::OneUptime { connection_string })
            }
            Some("Probe") => {
                let probe_id = value.get("probeId").and_then(Value::as_str);
                let Some(probe_id) = self.probe(probe_id.unwrap_or_default()).await? else {
                    return refuse(CHOOSE_A_PROBE);
                };
                let variable = value
                    .get("probeConnectionVariable")
                    .and_then(Value::as_str)
                    .map(js_trim)
                    .filter(|name| is_valid_probe_connection_variable(name));
                let Some(variable) = variable else {
                    return refuse(name_the_variable());
                };
                Ok(WayInAskedFor::Probe {
                    probe_id,
                    variable: variable.to_string(),
                })
            }
            Some("DatabaseAgent") => {
                self.agent_choice(
                    &store.kind,
                    value.get("databaseServerId"),
                    value.get("databaseName"),
                )
                .await
            }
            _ => refuse(
                "Choose who connects: OneUptime, a probe in your network, or a Database Agent.",
            ),
        }
    }

    /// A new name, a new way in, a Dataverse environment's tables to watch, or more than one
    /// (`update`). Data Observability's own columns are written as OneUptime; the connection Data
    /// Security samples with, while it does, only through Data Security's path, as the caller.
    pub async fn update(&self, id: Uuid, body: &Value) -> Result<(), DbError> {
        if !self.may_connect() {
            return Err(not_permitted());
        }
        let store = self.store(id, DatabaseUse::Connect).await?;
        let (name, connection, watched_tables) = (
            body.get("name"),
            body.get("connection"),
            body.get("watchedTables"),
        );
        if name.is_none() && connection.is_none() && watched_tables.is_none() {
            return refuse(
                "Give the database a new name, a new way to reach it, or the tables to watch.",
            );
        }
        let mut own = Map::new();
        if let Some(name) = name {
            let name = js_trim(name.as_str().unwrap_or_default());
            if name.is_empty() {
                return refuse(NAME_IT);
            }
            if utf16_len(name) > MAX_NAME_LENGTH {
                return refuse("Give the database a name of at most 500 characters.");
            }
            own.insert("name".to_string(), json!(name));
        }
        let now = json!(iso(self.now));
        // Collected again at once, so a table named is watched now, and one no longer named
        // forgotten.
        let mut read_next_by = None;
        if let Some(tables) = watched_tables {
            if store.kind != kind::DATAVERSE {
                return refuse("Only a Dataverse environment's tables are named to watch: every table of any other database is watched.");
            }
            let tables =
                normalize_watched_dataverse_tables(Some(tables)).map_err(DbError::BadData)?;
            own.insert("watchedTables".to_string(), json!(tables));
            own.insert("nextTableHealthCollectionAt".to_string(), now.clone());
            read_next_by = Some(store.collector());
        }
        let mut shared = Map::new();
        if let Some(connection) = connection {
            let asked = self.way_in_asked_for(&store, connection).await?;
            read_next_by = Some(asked.collector());
            shared = shared_changes(&store, &asked);
            let (server, database) = match &asked {
                WayInAskedFor::DatabaseAgent {
                    server_id,
                    database_name,
                } => (json!(server_id.to_string()), json!(database_name)),
                _ => (Value::Null, Value::Null),
            };
            own.extend([
                ("tableHealthDatabaseServerId".to_string(), server),
                ("tableHealthDatabaseName".to_string(), database),
                // A new way in is tried at once, every table the database refused asked again.
                ("nextTableHealthCollectionAt".to_string(), now),
                ("tableHealthSkippedTables".to_string(), Value::Null),
            ]);
        }
        if !shared.is_empty() && store.is_sampled() {
            if !self.may_data_security(id, false).await? {
                return Err(DbError::NotAuthorized(
                    CONNECTION_CHANGE_REFUSAL.to_string(),
                ));
            }
            // Data Security's own path, as the caller: its permissions, its rules for what it
            // samples, its timeline.
            self.service
                .update_one_by_id(
                    table("DataStore")?,
                    id,
                    std::mem::take(&mut shared),
                    None,
                    self.props,
                )
                .await?;
        }
        own.extend(shared);
        self.write_columns(id, own).await?;
        // OneUptime's workers read it now; a probe or a Database Agent at its next poll.
        if read_next_by == Some(Collector::OneUptime) && store.is_watched {
            self.collect_now(id).await;
        }
        Ok(())
    }

    /// Data Observability stops reading the database and forgets what it kept of it (`remove`).
    /// The monitors that watch it are the Monitors product's, kept: the confirmation counts them.
    pub async fn remove(&self, id: Uuid) -> Result<(), DbError> {
        if !self.may_connect() {
            return Err(not_permitted());
        }
        let store = self.store(id, DatabaseUse::Connect).await?;
        self.assert_reaches_every_table(id).await?;
        let stores = table("DataStore")?;
        let told: &'static [&'static str] = &["isTableHealthEnabled", "tableHealthRemovedAt"];
        let before = self.service.row_for_audit_log(stores, store.id, told).await;
        // Stopped first, so no collection writes a table back while its tables go.
        let mut stopped = query([
            ("isTableHealthEnabled", json!(false)),
            ("tableHealthRemovedAt", json!(iso(self.now))),
        ]);
        for column in [
            "nextTableHealthCollectionAt",
            "tableHealthDatabaseServerId",
            "tableHealthDatabaseName",
            "tableHealthStatus",
            "tableHealthMessage",
            "tableHealthCollectedAt",
            "tableHealthAttemptedAt",
            "tableHealthAssetCount",
            "tableHealthTarget",
            "tableHealthSkippedTables",
            "newPersonalDataColumns",
        ] {
            stopped.insert(column.to_string(), Value::Null);
        }
        self.service
            .update_columns_by_id_without_hooks(stores, store.id, stopped)
            .await?;
        // Its tables take their checks, history, lineage and alerts' causes with them.
        for of_the_store in ["DataAsset", "DataAlert", "DataWarehouseJob"] {
            loop {
                let delete = DeleteBy::new(
                    query([
                        ("projectId", json!(self.project_id.to_string())),
                        ("dataStoreId", json!(store.id.to_string())),
                    ]),
                    self.root(),
                );
                let page = u64::from(delete.limit);
                if self.service.delete_by(table(of_the_store)?, delete).await? < page {
                    break;
                }
            }
        }
        self.service
            .record_change_since(
                stores,
                (store.id, self.project_id),
                before,
                told,
                self.props,
            )
            .await;
        Ok(())
    }

    /// Deletes the database from OneUptime (`delete`). Data Observability's to delete when Data
    /// Security holds nothing of it; else only through Data Security's delete, as the caller.
    pub async fn delete(&self, id: Uuid) -> Result<(), DbError> {
        if !self.may_connect() {
            return Err(not_permitted());
        }
        let store = self.store(id, DatabaseUse::Connect).await?;
        self.assert_reaches_every_table(id).await?;
        let uses = self.uses(id).await?;
        let stores = table("DataStore")?;
        if is_relied_on(&store, &uses) {
            if !self.may_data_security(id, true).await? {
                return Err(DbError::NotAuthorized(DELETE_REFUSAL.to_string()));
            }
            // Data Security's own delete: its permissions and labels, its audit log.
            self.service
                .delete_one_by_id(stores, id, false, self.props)
                .await?;
            return Ok(());
        }
        // The store is Data Security's record, and this one Data Observability's to delete: so
        // deleted as OneUptime, and recorded as the caller's, with what it held.
        let held = self
            .service
            .rows_before_delete(stores, &[id], self.props)
            .await?;
        self.service
            .delete_one_by_id(stores, id, false, &self.root())
            .await?;
        self.service
            .record_deletes_in_audit_log(stores, &[id], held, self.props)
            .await;
        Ok(())
    }

    /// Connects a database: a new store, or the connection of one the project already knows of
    /// (`connectStore`). Returns the store.
    pub async fn connect(&self, body: &Value) -> Result<Uuid, DbError> {
        let text = |name: &str| body.get(name).and_then(Value::as_str).unwrap_or_default();
        let name = js_trim(text("name"));
        let info =
            kind_info(text("kind")).filter(|info| DATA_OBSERVABILITY_KINDS.contains(&info.kind));
        if name.is_empty() {
            return refuse(NAME_IT);
        }
        let Some(info) = info else {
            return refuse(format!(
                "Choose one of: {}.",
                DATA_OBSERVABILITY_KINDS.join(", ")
            ));
        };
        let connection_string = text_or_none(Some(js_trim(text("connectionString"))));
        let asked = if !text("databaseServerId").is_empty() {
            // A Database Agent that already reaches the database: no login leaves it.
            Some(
                self.agent_choice(
                    info.kind,
                    body.get("databaseServerId"),
                    body.get("databaseName"),
                )
                .await?,
            )
        } else if !text("probeId").is_empty() {
            if !is_js_uuid(text("probeId")) {
                return refuse("Probe not found.");
            }
            let Some(probe_id) = self.probe(text("probeId")).await? else {
                return refuse(CHOOSE_A_PROBE);
            };
            let variable = text("probeConnectionVariable");
            if !is_valid_probe_connection_variable(variable) {
                return refuse(name_the_variable());
            }
            Some(WayInAskedFor::Probe {
                probe_id,
                variable: variable.to_string(),
            })
        } else {
            connection_string.map(|connection| WayInAskedFor::OneUptime {
                connection_string: Some(connection.to_string()),
            })
        };
        // A store the project already knows of takes the connection, rather than a second row,
        // and may keep the connection string Data Security keeps for it.
        let known = text("dataStoreId");
        if !known.is_empty() {
            return self.connect_known(known, asked).await;
        }
        let Some(asked) = asked else {
            return refuse(NO_WAY_IN);
        };
        let now = json!(iso(self.now));
        let mut store = query([
            ("projectId", json!(self.project_id.to_string())),
            ("name", json!(name)),
            ("kind", json!(info.kind)),
            ("provider", json!(info.provider)),
            ("family", json!(info.family)),
            // Data Security lists it as connected from here: Data Observability's to delete while
            // Data Security holds nothing of it.
            ("discoveredFrom", json!(DATA_OBSERVABILITY_FOUND_FROM)),
            ("storeKey", json!(format!("manual:{}", Uuid::new_v4()))),
            ("firstSeenAt", now.clone()),
            ("lastSeenAt", now.clone()),
            ("isTableHealthEnabled", json!(true)),
            ("nextTableHealthCollectionAt", now),
            // Data Observability reads the catalog; content scans are Data Security's to turn on.
            ("isContentScanEnabled", json!(false)),
        ]);
        let collector = asked.collector();
        store.extend(way_in_columns(asked));
        let created = self
            .service
            .create(table("DataStore")?, store, &self.root(), Vec::new())
            .await?;
        let Some(id) = created
            .record
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .and_then(|id| Uuid::parse_str(&id).ok())
        else {
            return Err(DbError::Database(
                "The database was saved without an id.".to_string(),
            ));
        };
        // OneUptime's workers read it now; a probe or a Database Agent at its next poll.
        if collector == Collector::OneUptime {
            self.collect_now(id).await;
        }
        Ok(id)
    }

    /// The connection of a store the project knows of (`connectKnownStore`).
    async fn connect_known(
        &self,
        known: &str,
        asked: Option<WayInAskedFor>,
    ) -> Result<Uuid, DbError> {
        let kinds: Vec<String> = DATA_OBSERVABILITY_KINDS
            .iter()
            .map(|kind| (*kind).to_string())
            .collect();
        let found = match Some(known)
            .filter(|id| is_js_uuid(id))
            .and_then(|id| Uuid::parse_str(id).ok())
        {
            Some(id) => sqlx::query(
                r#"SELECT "_id", "kind", COALESCE("connectionString", '') <> '' AS "hasConnection",
                          "scanProbeId"
                   FROM "DataStore"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "isArchived" = false
                     AND "kind" = ANY($3) AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(self.project_id)
            .bind(&kinds)
            .fetch_optional(self.pool)
            .await
            .map_err(db)?,
            None => None,
        };
        let Some(row) = found else {
            return refuse(DATABASE_NOT_FOUND);
        };
        let id: Uuid = row.try_get("_id").map_err(db)?;
        if !self.databases.reaches(id, DatabaseUse::Connect).await? {
            return refuse(DATABASE_NOT_FOUND);
        }
        let kind: Option<String> = row.try_get("kind").map_err(db)?;
        let has_connection: bool = row.try_get("hasConnection").map_err(db)?;
        let scan_probe_id: Option<Uuid> = row.try_get("scanProbeId").map_err(db)?;
        let is_by_agent = matches!(asked, Some(WayInAskedFor::DatabaseAgent { .. }));
        if is_by_agent && database_agent_engine_of_kind(kind.as_deref()).is_none() {
            return refuse(AGENT_READS_TWO_ENGINES);
        }
        if asked.is_none() && !has_connection {
            return refuse(NO_WAY_IN);
        }
        let collector = asked
            .as_ref()
            .map_or(Collector::OneUptime, WayInAskedFor::collector);
        let mut data = query([
            ("isTableHealthEnabled", json!(true)),
            // Removed from Data Observability once: connected again, it is back.
            ("tableHealthRemovedAt", Value::Null),
            ("nextTableHealthCollectionAt", json!(iso(self.now))),
            ("tableHealthDatabaseServerId", Value::Null),
            ("tableHealthDatabaseName", Value::Null),
        ]);
        // A store with no way in until now was never sampled by Data Security, whatever its switch
        // said. Connected from here, it stays so: the login given here reads the catalog, and no
        // value leaves the database until Data Security turns its content scans on.
        if !has_connection && scan_probe_id.is_none() && !is_by_agent {
            data.insert("isContentScanEnabled".to_string(), json!(false));
        }
        if let Some(asked) = asked {
            data.extend(way_in_columns(asked));
        }
        self.service
            .update_one_by_id(table("DataStore")?, id, data, None, &self.root())
            .await?;
        if collector == Collector::OneUptime {
            self.collect_now(id).await;
        }
        Ok(id)
    }

    /// Which paths of a bucket are watched, from now on (`storagePathsSave`). Returns the bucket
    /// - its name and kind - when none are left.
    pub async fn watch_paths(
        &self,
        id: Uuid,
        paths: &Value,
    ) -> Result<Option<(String, String)>, DbError> {
        let kinds: Vec<String> = OBJECT_STORE_KINDS
            .iter()
            .map(|kind| (*kind).to_string())
            .collect();
        let bucket: Option<(String, String)> = sqlx::query_as(
            r#"SELECT "name", "kind" FROM "DataStore"
               WHERE "_id" = $1 AND "projectId" = $2 AND "isArchived" = false
                 AND "kind" = ANY($3) AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(&kinds)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        let reaches = self.databases.reaches(id, DatabaseUse::Connect).await?;
        let Some(bucket) = bucket.filter(|_| reaches) else {
            return refuse("Bucket not found.");
        };
        let mut data = query([("watchedPaths", paths.clone())]);
        if !paths.is_null() {
            data.insert("isTableHealthEnabled".to_string(), json!(true));
            data.insert("nextTableHealthCollectionAt".to_string(), Value::Null);
        }
        self.write_columns(id, data).await?;
        Ok(paths.is_null().then_some(bucket))
    }
}

/// The columns a way in is kept in.
fn way_in_columns(asked: WayInAskedFor) -> Map<String, Value> {
    match asked {
        WayInAskedFor::OneUptime { connection_string } => connection_string
            .map(|connection| query([("connectionString", json!(connection))]))
            .unwrap_or_default(),
        WayInAskedFor::Probe { probe_id, variable } => query([
            ("scanProbeId", json!(probe_id.to_string())),
            ("probeConnectionVariable", json!(variable)),
        ]),
        WayInAskedFor::DatabaseAgent {
            server_id,
            database_name,
        } => query([
            ("tableHealthDatabaseServerId", json!(server_id.to_string())),
            ("tableHealthDatabaseName", json!(database_name)),
        ]),
    }
}

/// What a caller who may not connect databases is refused with.
fn not_permitted() -> DbError {
    DbError::NotAuthorized(crate::security_data::DATA_OBSERVABILITY_REFUSED.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store {
            id: Uuid::nil(),
            name: "orders".to_string(),
            kind: "PostgreSQL".to_string(),
            discovered_from: Some(DATA_OBSERVABILITY_FOUND_FROM.to_string()),
            has_author: false,
            is_watched: true,
            is_content_scan_enabled: false,
            connection_string: None,
            scan_probe_id: None,
            probe_name: None,
            probe_connection_variable: None,
            database_server_id: None,
            database_name: None,
            finding_count: 0,
            has_record_of_processing: false,
            watched_tables: None,
        }
    }

    #[test]
    fn data_security_relies_on_what_it_found_samples_or_keeps_something_of() {
        let none = Uses::default();
        assert!(!is_relied_on(&store(), &none));
        let by_hand = |has_author| Store {
            discovered_from: Some("Manual".to_string()),
            has_author,
            ..store()
        };
        assert!(!is_relied_on(&by_hand(false), &none));
        assert!(is_relied_on(&by_hand(true), &none));
        for relied in [
            Store {
                discovered_from: Some("Service map".to_string()),
                ..store()
            },
            Store {
                discovered_from: None,
                ..store()
            },
            Store {
                is_content_scan_enabled: true,
                ..store()
            },
            Store {
                finding_count: 1,
                ..store()
            },
            Store {
                has_record_of_processing: true,
                ..store()
            },
        ] {
            assert!(is_relied_on(&relied, &none), "{relied:?}");
        }
        for uses in [
            Uses { issues: 1, ..none },
            Uses { scans: 1, ..none },
            Uses { owners: 1, ..none },
        ] {
            assert!(is_relied_on(&store(), &uses), "{uses:?}");
        }
        assert!(!is_relied_on(
            &store(),
            &Uses {
                tables: 9,
                checks: 9,
                monitors: 9,
                ..none
            }
        ));
        // A warehouse Data Security cannot sample is not sampled, whatever its switch says.
        let warehouse = Store {
            kind: "Snowflake".to_string(),
            is_content_scan_enabled: true,
            ..store()
        };
        assert!(!is_relied_on(&warehouse, &none));
    }

    #[test]
    fn a_new_way_in_writes_only_what_changes_of_the_shared_connection() {
        let connection = |text: &str| WayInAskedFor::OneUptime {
            connection_string: Some(text.to_string()),
        };
        let agent = WayInAskedFor::DatabaseAgent {
            server_id: Uuid::nil(),
            database_name: None,
        };
        let by_probe = Store {
            scan_probe_id: Some(Uuid::nil()),
            probe_connection_variable: Some("ORDERS_DB".to_string()),
            ..store()
        };
        assert_eq!(
            Value::Object(shared_changes(&by_probe, &connection("postgres://db"))),
            json!({ "connectionString": "postgres://db", "scanProbeId": null,
                    "probeConnectionVariable": null })
        );
        let probe = WayInAskedFor::Probe {
            probe_id: Uuid::nil(),
            variable: "ORDERS_DB".to_string(),
        };
        assert!(shared_changes(&by_probe, &probe).is_empty());
        let saved = Store {
            connection_string: Some("encrypted".to_string()),
            ..store()
        };
        assert_eq!(
            Value::Object(shared_changes(&saved, &probe)),
            json!({ "scanProbeId": Uuid::nil().to_string(),
                    "probeConnectionVariable": "ORDERS_DB", "connectionString": null })
        );
        // OneUptime keeps no login it no longer uses; the one Data Security samples with stays.
        assert_eq!(
            Value::Object(shared_changes(&saved, &agent)),
            json!({ "connectionString": null })
        );
        let sampled = Store {
            is_content_scan_enabled: true,
            ..saved
        };
        assert!(shared_changes(&sampled, &agent).is_empty());
    }
}
