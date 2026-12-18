//! `DataStoreService`'s hooks (Node's `DataStoreService.ts`, `DataStoreChangeFeed.ts` and the
//! data store rule engines at `9d77202ce4e`).
//!
//! Most stores are found and written by OneUptime alone. People add the ones no scan can find -
//! a database only a probe can reach - and change how a store is treated: its environment, a
//! sensitivity of their own, whether it is public by design or used for AI, how it may be
//! scanned. Any of those changes what the checks say, so a change queues the project's
//! evaluation; a new store takes its labels and owners from the project's rules.
//!
//! The store's timeline says when it was found or added, and what a person changed on it and to
//! what - never a secret. A store deleted takes its issues with it, and an alert an open one
//! raised ends with it.

use super::common::{date_text, id_of, now, select, text_of, truthy_text_of, SecurityDataHookDeps};
use super::data_rows::{project_ids_of, rows_deleted};
use super::data_security_jobs::queue_data_security_evaluations;
use super::label_owner_rules::{apply_rules, label_ids_of, RuledRecords, RuledTable};
use super::probe_stores::{make_due_now, tell_probes, DueColumn, ProbeStores};
use super::rule_criteria::RuleFacts;
use crate::data_security::feed::{store_markdown_link, BLUE_500, DATA_STORE_FEED, GRAY_500};
use crate::data_security::issue_alerts::{resolve_for_closed_issues, ClosedIssue};
use crate::data_security::kinds::{environment, kind, kind_info, provider, SEARCH_ENGINE_KINDS};
use crate::data_security::posture::{exposure, exposure_of, Posture};
use crate::data_security::risk::Sensitivity;
use crate::data_security::search_connection::read_search_connection;
use async_trait::async_trait;
use ou_database_agent::js::{js_trim, utf16_prefix};
use ou_db_pg::data_store_kinds::collector_engine_of_kind;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, user_markdown, FeedItem};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// Why a deleted store's issues are no longer open, for their alerts (`DELETED_STORE_WHY`).
pub const DELETED_STORE_WHY: &str = "its store was deleted";
/// The two names a store's scan probe is written by.
const SCAN_PROBE: [&str; 2] = ["scanProbeId", "scanProbe"];
/// What a person may set about a store that changes what its checks say.
const DECIDE_CHECKS: [&str; 6] = [
    "environment",
    "sensitivityOverride",
    "isPublicByDesign",
    "isAiData",
    "isContentScanEnabled",
    "scanExclusions",
];
/// The most paths a store's table health watches (`MAX_WATCHED_PATHS_PER_STORE`).
const MAX_WATCHED_PATHS: usize = 50;
const MAX_WATCHED_PATH_LENGTH: usize = 500;
/// The most tables one Dataverse environment names to watch (`MAX_WATCHED_DATAVERSE_TABLES`).
const MAX_WATCHED_DATAVERSE_TABLES: usize = 500;
/// The most open issues one delete reads.
const MAX_OPEN_ISSUES: i64 = 10_000;

/// The six legal bases of a record of processing (`RECORD_LEGAL_BASES`).
pub const RECORD_LEGAL_BASES: [&str; 6] = [
    "Consent",
    "Contract",
    "Legal obligation",
    "Vital interests",
    "Public task",
    "Legitimate interests",
];
/// The people a record of processing may be about, in its order (`RECORD_PEOPLE`).
pub const RECORD_PEOPLE: [&str; 12] = [
    "Customers",
    "Users",
    "Prospects",
    "Website visitors",
    "Employees",
    "Job applicants",
    "Contractors",
    "Business contacts",
    "Patients",
    "Students",
    "Children",
    "Members of the public",
];
const RECORD_VALUE_NOT_ALLOWED: &str = "Pick one of the listed values, then save it again.";

/// The tables whose rules give a data store its labels and owners.
static DATA_STORES: RuledTable = RuledTable {
    table: "DataStore",
    id_column: "dataStoreId",
    noun: "data store",
    pattern_columns: &[
        "nameRegexPattern",
        "descriptionRegexPattern",
        "cloudTagPattern",
    ],
    feed: DATA_STORE_FEED,
};

fn refuse<T>(message: impl Into<String>) -> Result<T, DbError> {
    Err(DbError::BadData(message.into()))
}

/// `readEnvironment`.
fn read_environment(value: &Value) -> Result<Value, DbError> {
    match value.as_str() {
        Some(text) if environment::ALL.contains(&text) => Ok(json!(text)),
        _ => refuse(
            "Choose the store's environment: Production, Staging, Development, Test or Unknown.",
        ),
    }
}

/// `readSensitivityOverride`: a person's own sensitivity, or none.
fn read_sensitivity_override(value: &Value) -> Result<Value, DbError> {
    match value {
        Value::Null => Ok(Value::Null),
        Value::String(text) if text.is_empty() => Ok(Value::Null),
        Value::String(text) if Sensitivity::parse(text).is_some() => Ok(json!(text)),
        _ => refuse("Choose a sensitivity: Restricted, Confidential, Internal or Public."),
    }
}

/// `readRecordColumns`: the legal basis and the people a person writes into the store's record
/// of processing - one of the six bases, the listed categories each once, or nothing.
fn read_record_columns(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(basis) = data.get_mut("legalBasis") {
        *basis = match &*basis {
            Value::Null => Value::Null,
            Value::String(text) => match js_trim(text) {
                "" => Value::Null,
                text if RECORD_LEGAL_BASES.contains(&text) => json!(text),
                _ => return refuse(RECORD_VALUE_NOT_ALLOWED),
            },
            _ => return refuse(RECORD_VALUE_NOT_ALLOWED),
        };
    }
    if let Some(people) = data.get_mut("dataSubjects") {
        *people = match &*people {
            Value::Null => Value::Null,
            Value::Array(named)
                if named
                    .iter()
                    .all(|who| who.as_str().is_some_and(|who| RECORD_PEOPLE.contains(&who))) =>
            {
                let listed: Vec<&str> = RECORD_PEOPLE
                    .into_iter()
                    .filter(|who| named.iter().any(|name| name.as_str() == Some(who)))
                    .collect();
                if listed.is_empty() {
                    Value::Null
                } else {
                    json!(listed)
                }
            }
            _ => return refuse(RECORD_VALUE_NOT_ALLOWED),
        };
    }
    Ok(())
}

/// A connection string's scheme, lower-cased.
fn has_scheme(text: &str, schemes: &[&str]) -> bool {
    text.split_once("://")
        .is_some_and(|(scheme, _)| schemes.contains(&scheme.to_ascii_lowercase().as_str()))
}

/// `readConnectionString`, of a person's: a store they add is sampled with a read-only
/// connection string its kind's sampler reads - a database's by its engine's scheme, a search
/// cluster's by its address. Anything else is refused now rather than failing every scan later,
/// and so is one for a kind nothing reads one for: it would be saved and never used. The kinds
/// only Data Observability reads take theirs as its engine reads them, checked when it connects.
fn read_connection_string(value: &Value, of_kind: Option<&str>) -> Result<Option<String>, DbError> {
    let text = match value {
        Value::Null => return Ok(None),
        Value::String(text) => js_trim(text),
        _ => return refuse("The connection string must be text."),
    };
    if text.is_empty() {
        return Ok(None);
    }
    let of_kind = of_kind.unwrap_or_default();
    let (schemes, refusal): (&[&str], &str) = match of_kind {
        kind::POSTGRESQL => (
            &["postgres", "postgresql"],
            "Enter a PostgreSQL connection string, such as postgresql://reader:password@db.internal:5432/app.",
        ),
        kind::MYSQL => (
            &["mysql", "mariadb"],
            "Enter a MySQL or MariaDB connection string, such as mysql://reader:password@db.internal:3306/app.",
        ),
        kind::SQL_SERVER => (
            &["mssql", "sqlserver"],
            "Enter a SQL Server connection string, such as mssql://reader:password@db.internal:1433/app.",
        ),
        _ => (&[], ""),
    };
    if !schemes.is_empty() && !has_scheme(text, schemes) {
        return refuse(refusal);
    }
    if SEARCH_ENGINE_KINDS.contains(&of_kind) {
        read_search_connection(text).map_err(DbError::BadData)?;
    } else if schemes.is_empty() && collector_engine_of_kind(Some(of_kind)).is_none() {
        let whose = kind_info(of_kind).map_or_else(
            || "this kind of store's".to_string(),
            |info| format!("a {} store's", info.kind),
        );
        return refuse(format!("OneUptime cannot sample {whose} content yet, so it takes no connection string. Leave it empty: the store is still tracked."));
    }
    Ok(Some(text.to_string()))
}

/// `normalizeWatchedPaths`: the paths cleaned up - one per line, each once, with no leading
/// slash - or nothing when none are left.
pub(crate) fn normalized_watched_paths(value: &Value) -> Value {
    let mut paths: Vec<&str> = Vec::new();
    for line in value.as_str().unwrap_or_default().split('\n') {
        let path = js_trim(line).trim_start_matches('/');
        let path = utf16_prefix(path, MAX_WATCHED_PATH_LENGTH);
        if !path.is_empty() && !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths.truncate(MAX_WATCHED_PATHS);
    if paths.is_empty() {
        Value::Null
    } else {
        json!(paths.join("\n"))
    }
}

/// `DATAVERSE_LOGICAL_NAME_PATTERN`.
fn is_dataverse_logical_name(name: &str) -> bool {
    name.len() <= 128
        && name.starts_with(|first: char| first.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// `normalizeWatchedDataverseTables`: a Dataverse environment's tables named to watch, by their
/// logical names, each once; or none.
fn normalized_watched_tables(value: &Value) -> Result<Value, DbError> {
    let written: Vec<&str> = match value {
        Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
        Value::String(text) => text.split(['\r', '\n', ',', ';']).collect(),
        _ => Vec::new(),
    };
    let (mut tables, mut invalid): (Vec<String>, Vec<&str>) = (Vec::new(), Vec::new());
    for name in written
        .into_iter()
        .map(js_trim)
        .filter(|name| !name.is_empty())
    {
        let table = name.to_lowercase();
        if !is_dataverse_logical_name(&table) {
            let said = utf16_prefix(name, 60);
            if !invalid.contains(&said) {
                invalid.push(said);
            }
        } else if !tables.contains(&table) {
            tables.push(table);
        }
    }
    if !invalid.is_empty() {
        let mut named: Vec<String> = invalid
            .iter()
            .take(3)
            .map(|name| format!("\"{name}\""))
            .collect();
        if invalid.len() > 3 {
            named.push("...".to_string());
        }
        let what = if invalid.len() == 1 {
            "is not a table's logical name"
        } else {
            "are not tables' logical names"
        };
        return refuse(format!("{} {what}. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.", named.join(", ")));
    }
    if tables.len() > MAX_WATCHED_DATAVERSE_TABLES {
        return refuse(format!(
            "{} tables are named: name at most {MAX_WATCHED_DATAVERSE_TABLES}.",
            tables.len()
        ));
    }
    Ok(if tables.is_empty() {
        Value::Null
    } else {
        json!(tables)
    })
}

/// How the timeline shows what a column became.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    /// The value itself.
    Value,
    /// On, or Off.
    Switch,
    /// Only that it changed.
    Named,
}

/// `DATA_STORE_COLUMNS_ON_THE_TIMELINE`: what a person may change, by the names a write may use,
/// with its title and how it is shown.
const ON_THE_TIMELINE: [(&[&str], &str, Shown); 19] = [
    (&["name"], "Name", Shown::Named),
    (&["description"], "Description", Shown::Named),
    (&["environment"], "Environment", Shown::Value),
    (
        &["sensitivityOverride"],
        "Sensitivity Override",
        Shown::Value,
    ),
    (&["isPublicByDesign"], "Public By Design", Shown::Switch),
    (&["isAiData"], "Used For AI", Shown::Switch),
    (&["isContentScanEnabled"], "Scan Content", Shown::Switch),
    (
        &["isTableHealthEnabled"],
        "Watch Table Health",
        Shown::Switch,
    ),
    (
        &["scanProbe", "scanProbeId"],
        "Scan From Probe",
        Shown::Named,
    ),
    (
        &["probeConnectionVariable"],
        "Probe Connection Variable",
        Shown::Named,
    ),
    // A secret: that it changed, never what to.
    (&["connectionString"], "Connection String", Shown::Named),
    (&["scanExclusions"], "Scan Exclusions", Shown::Named),
    (&["watchedPaths"], "Watched Paths", Shown::Named),
    (&["watchedTables"], "Watched Tables", Shown::Named),
    (&["purpose"], "Purpose", Shown::Named),
    (&["retention"], "Retention", Shown::Named),
    (&["legalBasis"], "Legal Basis", Shown::Value),
    (&["dataSubjects"], "People It Is About", Shown::Named),
    (&["labels"], "Labels", Shown::Named),
];

/// `describeDataStoreChanges`: what the update changed, a line for each column.
fn changes_on_the_timeline(data: &PgRow) -> Vec<MarkdownText> {
    ON_THE_TIMELINE
        .iter()
        .filter_map(|(names, title, shown)| {
            let value = names.iter().find_map(|name| data.get(*name))?;
            let shown = match (shown, value) {
                (Shown::Named, _) => None,
                (Shown::Switch, Value::Bool(true)) => Some("On"),
                (Shown::Switch, _) => Some("Off"),
                (Shown::Value, Value::String(text)) if !text.is_empty() => Some(text.as_str()),
                // An override taken off: the store goes by its scans again.
                (Shown::Value, _) if names.contains(&"sensitivityOverride") => {
                    Some("As its scans find")
                }
                (Shown::Value, _) => Some("None"),
            };
            Some(match shown {
                Some(shown) => FeedMarkdown::template(
                    &["**", "**: ", ""],
                    &[MarkdownArg::Text(title), MarkdownArg::Text(shown)],
                ),
                None => FeedMarkdown::template(&["**", "** changed"], &[MarkdownArg::Text(title)]),
            })
        })
        .collect()
}

/// `getDueColumnsMadeClaimable`: which of a probe store's collections an update may make
/// claimable again. The probes' claims set a store aside for up to a quarter of an hour at a
/// time while nothing may collect or scan it, and turning it back on must not wait for that.
fn due_columns_made_claimable(data: &PgRow) -> Result<Vec<DueColumn>, DbError> {
    let is_either = data.get("isArchived") == Some(&Value::Bool(false))
        || truthy_text_of(data, "probeConnectionVariable").is_some()
        || relation_id::read_consistent(data, &SCAN_PROBE, "Scan From Probe")?.is_some();
    let is_on = |column: &str| data.get(column) == Some(&Value::Bool(true));
    let mut due = Vec::new();
    if is_either || is_on("isTableHealthEnabled") {
        due.push(DueColumn::TableHealth);
    }
    if is_either || is_on("isContentScanEnabled") {
        due.push(DueColumn::ContentScan);
    }
    Ok(due)
}

/// The stores a delete removes, and their open issues, read before it takes them.
#[derive(Debug, Default)]
struct DeletedStores {
    stores: Vec<PgRow>,
    /// Each open issue: itself, its project and its store.
    open_issues: Vec<(Uuid, Uuid, Uuid)>,
}

/// `DataStoreService`'s hooks.
#[derive(Debug, Clone)]
pub struct DataStoreHooks {
    deps: SecurityDataHookDeps,
}

impl DataStoreHooks {
    /// The hooks, applying the project's rules and queueing its evaluation in `deps`'s database,
    /// and telling a store's probe through its cache.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }

    /// `makeDueNow`, of these stores, where a probe scans them. Never fails the write it follows:
    /// the store is saved already.
    async fn make_due(&self, ids: &[Uuid], columns: &[DueColumn]) {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return;
        };
        match make_due_now(pool, ProbeStores::Named(ids), columns, now()).await {
            Ok(probes) => tell_probes(&self.deps, &probes, columns).await,
            Err(error) => tracing::error!("DataStoreService: could not make probe stores due after a write that can make them claimable; their probe picks them up within a quarter of an hour: {error}"),
        }
    }

    /// `writeUpdatedFeed`: what a person changed, on each store's timeline.
    async fn write_updated_feed(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        update_by: &UpdateBy,
        ids: &[Uuid],
    ) -> Result<(), String> {
        let changes = changes_on_the_timeline(&update_by.data);
        if changes.is_empty() {
            return Ok(());
        }
        let more: Vec<&str> = changes.iter().map(MarkdownText::as_str).collect();
        let more = more.join("\n\n");
        let user_id = update_by.props.user_id.as_deref();
        let stores: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "_id", "projectId" FROM "DataStore" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(ids)
        .fetch_all(pool)
        .await
        .map_err(|error| error.to_string())?;
        for (id, project_id) in stores {
            let link = store_markdown_link(pool, &self.deps.dashboard_url, project_id, id).await;
            let project = project_id.to_string();
            let by_whom = match user_id {
                Some(user_id) => Some(
                    user_markdown(
                        ctx.service,
                        &self.deps.dashboard_url,
                        user_id,
                        Some(&project),
                    )
                    .await
                    .map_err(|error| error.to_string())?,
                ),
                None => None,
            };
            let line = match &by_whom {
                Some(who) => FeedMarkdown::template(
                    &["📝 ", " was updated by **", "**."],
                    &[MarkdownArg::Markdown(&link), MarkdownArg::Markdown(who)],
                ),
                None => FeedMarkdown::template(
                    &["📝 ", " was updated."],
                    &[MarkdownArg::Markdown(&link)],
                ),
            };
            create_feed_item(
                ctx.service,
                DATA_STORE_FEED,
                FeedItem {
                    record_id: id.to_string(),
                    project_id: project,
                    event_type: "DataStoreUpdated".to_string(),
                    feed_info_in_markdown: line.as_str().to_string(),
                    more_information_in_markdown: Some(more.clone()),
                    display_color: Some(GRAY_500.to_string()),
                    user_id: user_id.map(str::to_string),
                    ..FeedItem::default()
                },
            )
            .await;
        }
        Ok(())
    }
}

#[async_trait]
impl RuledRecords for DataStoreHooks {
    fn table(&self) -> &'static RuledTable {
        &DATA_STORES
    }

    async fn facts(&self, pool: &PgPool, id: Uuid) -> Result<Option<RuleFacts>, sqlx::Error> {
        let row: Option<(Option<String>, Option<String>, Option<Value>)> = sqlx::query_as(
            r#"SELECT "name", "description", "cloudTags" FROM "DataStore" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await?;
        let Some((name, description, tags)) = row else {
            return Ok(None);
        };
        Ok(Some(RuleFacts {
            label_ids: label_ids_of(pool, &DATA_STORES, id).await?,
            values: vec![
                ("nameRegexPattern", name.into_iter().collect()),
                ("descriptionRegexPattern", description.into_iter().collect()),
                ("cloudTagPattern", cloud_tag_values(tags.as_ref())),
            ],
        }))
    }

    async fn link(&self, pool: &PgPool, project_id: &str, id: Uuid) -> MarkdownText {
        let project = Uuid::parse_str(project_id).unwrap_or_default();
        store_markdown_link(pool, &self.deps.dashboard_url, project, id).await
    }
}

/// `getCloudTagRuleMatchValues`: a store's tags as a rule matches them, each `key=value`, so one
/// pattern can say a key, a value or both.
fn cloud_tag_values(tags: Option<&Value>) -> Vec<String> {
    tags.and_then(Value::as_object)
        .map(|tags| {
            tags.iter()
                .filter_map(|(key, value)| Some(format!("{key}={}", value.as_str()?)))
                .collect()
        })
        .unwrap_or_default()
}

#[async_trait]
impl ModelHooks for DataStoreHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        // What a new store's exposure is before anything reads it: Not checked yet, or Can't be
        // checked for a kind nothing reads - never the Unknown of a read that could not tell.
        if truthy_text_of(data, "exposure").is_none_or(|text| text == exposure::UNKNOWN) {
            let posture = Posture::of(data.get("posture"));
            let exposure = exposure_of(&posture, text_of(data, "kind"));
            data.insert("exposure".to_string(), json!(exposure));
        }
        if let Some(tables) = data.get("watchedTables") {
            let tables = normalized_watched_tables(tables)?;
            data.insert("watchedTables".to_string(), tables);
        }
        if create_by.props.is_root {
            return Ok(OnCreate::new(create_by));
        }

        // A store a person adds: what they may say, and what follows from it.
        let data = &mut create_by.data;
        let Some(info) = text_of(data, "kind").and_then(kind_info) else {
            return refuse("Choose what kind of store it is.");
        };
        // OneUptime's own are declared for every project that has one: one added by hand would
        // be a second, with nothing in it.
        if info.is_declared {
            return refuse(format!(
                "OneUptime adds the {} store itself, once your project has such data.",
                info.kind
            ));
        }
        let name = js_trim(text_of(data, "name").unwrap_or_default()).to_string();
        if name.is_empty() {
            return refuse("Give the store a name.");
        }
        read_record_columns(data)?;
        let at = date_text(now());
        if let Some(value) = data.get("environment") {
            let value = read_environment(value)?;
            data.insert("environment".to_string(), value);
        }
        let sensitivity =
            read_sensitivity_override(data.get("sensitivityOverride").unwrap_or(&Value::Null))?;
        let connection = read_connection_string(
            data.get("connectionString").unwrap_or(&Value::Null),
            Some(info.kind),
        )?;
        if info.provider != provider::SELF_MANAGED
            && (connection.is_some() || truthy_text_of(data, "probeConnectionVariable").is_some())
        {
            return refuse("Only a self-managed database is scanned with a connection string.");
        }
        if let Some(connection) = connection {
            data.insert("connectionString".to_string(), json!(connection));
        }
        data.extend([
            ("name".to_string(), json!(name)),
            ("provider".to_string(), json!(info.provider)),
            ("family".to_string(), json!(info.family)),
            ("discoveredFrom".to_string(), json!("Manual")),
            (
                "storeKey".to_string(),
                json!(format!("manual:{}", Uuid::new_v4())),
            ),
            ("firstSeenAt".to_string(), json!(at)),
            ("lastSeenAt".to_string(), json!(at)),
            ("sensitivityOverride".to_string(), sensitivity),
        ]);
        Ok(OnCreate::new(create_by))
    }

    /// A new store takes its labels and owners from the project's rules, starts its timeline and
    /// has the project evaluated; one a probe scans is due for both of its collections at once.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let uuid_of = |column| id_of(&created, column).and_then(|id| Uuid::parse_str(&id).ok());
        let (Some(project_id), Some(id)) = (uuid_of("projectId"), uuid_of("_id")) else {
            return Ok(created);
        };
        let Some(pool) = self.deps.postgres.as_ref() else {
            tracing::error!(%project_id, %id, "DataStoreService.onCreateSuccess: the database is not reachable from this process");
            return Ok(created);
        };
        let project = project_id.to_string();
        let user_id = on_create.create_by.props.user_id.as_deref();
        let link = store_markdown_link(pool, &self.deps.dashboard_url, project_id, id).await;
        let how = if user_id.is_some() {
            " was added by hand."
        } else {
            " was discovered by Data Security."
        };
        let line = FeedMarkdown::template(&["", how], &[MarkdownArg::Markdown(&link)]);
        create_feed_item(
            ctx.service,
            DATA_STORE_FEED,
            FeedItem {
                record_id: id.to_string(),
                project_id: project.clone(),
                event_type: "DataStoreCreated".to_string(),
                feed_info_in_markdown: line.as_str().to_string(),
                display_color: Some(BLUE_500.to_string()),
                user_id: user_id.map(str::to_string),
                ..FeedItem::default()
            },
        )
        .await;
        apply_rules(self, ctx.service, pool, &project, id).await;
        queue_data_security_evaluations(Some(pool), [project.as_str()]).await;
        if relation_id::read_consistent(&created, &SCAN_PROBE, "Scan From Probe")?.is_some() {
            self.make_due(&[id], &DueColumn::ALL).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        read_record_columns(&mut update_by.data)?;
        if let Some(value) = update_by.data.get_mut("environment") {
            *value = read_environment(value)?;
        }
        if let Some(value) = update_by.data.get_mut("sensitivityOverride") {
            *value = read_sensitivity_override(value)?;
        }
        // A person's connection string is one Data Security can sample with, read for the kind
        // of each store it is saved on. OneUptime's own writes are Data Observability's, read
        // by its workers.
        let mut rows: Option<Vec<PgRow>> = None;
        if !update_by.props.is_root {
            if let Some(written) = update_by.data.get("connectionString").cloned() {
                let found = ctx
                    .service
                    .find_rows_and_hold_update_to_them(
                        ctx.table,
                        &mut update_by,
                        &select(&["_id", "projectId", "kind"]),
                    )
                    .await?;
                let mut connection = None;
                for row in &found {
                    connection = read_connection_string(&written, text_of(row, "kind"))?;
                }
                update_by
                    .data
                    .insert("connectionString".to_string(), json!(connection));
                rows = Some(found);
            }
        }
        if let Some(value) = update_by.data.get_mut("watchedPaths") {
            *value = normalized_watched_paths(value);
        }
        if let Some(value) = update_by.data.get_mut("watchedTables") {
            *value = normalized_watched_tables(value)?;
        }
        if let Some(value) = update_by.data.get_mut("name") {
            let name = js_trim(value.as_str().unwrap_or_default()).to_string();
            if name.is_empty() {
                return refuse("Give the store a name.");
            }
            *value = json!(name);
        }
        let decides_checks = DECIDE_CHECKS
            .iter()
            .any(|column| update_by.data.contains_key(*column));
        if !decides_checks || update_by.props.is_root {
            return Ok(OnUpdate::new(update_by));
        }
        let rows = match rows {
            Some(rows) => rows,
            None => {
                ctx.service
                    .find_rows_and_hold_update_to_them(
                        ctx.table,
                        &mut update_by,
                        &select(&["_id", "projectId"]),
                    )
                    .await?
            }
        };
        let projects = project_ids_of(&rows);
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(projects),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let due = due_columns_made_claimable(&on_update.update_by.data)?;
        if !updated_ids.is_empty() && !due.is_empty() {
            self.make_due(updated_ids, &due).await;
        }
        let projects: Vec<String> = on_update.carry_forward.take().unwrap_or_default();
        queue_data_security_evaluations(
            self.deps.postgres.as_ref(),
            projects.iter().map(String::as_str),
        )
        .await;
        // What a person changed; OneUptime's own writes are not recorded.
        if let (false, Some(pool)) = (
            on_update.update_by.props.is_root,
            self.deps.postgres.as_ref(),
        ) {
            if let Err(error) = self
                .write_updated_feed(ctx, pool, &on_update.update_by, updated_ids)
                .await
            {
                tracing::error!("DataStoreService.onUpdateSuccess: could not write what changed on the stores' timelines: {error}");
            }
        }
        Ok(())
    }

    /// The stores a delete removes, and the delete held to them, with their open issues: the
    /// issues go with the store, so they are read first.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let stores = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select(&["_id", "projectId"]),
            )
            .await?;
        let ids: Vec<Uuid> = stores
            .iter()
            .filter_map(|store| Uuid::parse_str(&id_of(store, "_id")?).ok())
            .collect();
        let open_issues = match self.deps.postgres.as_ref() {
            Some(pool) if !ids.is_empty() => sqlx::query_as(
                r#"SELECT "_id", "projectId", "dataStoreId" FROM "DataSecurityIssue"
                   WHERE "dataStoreId" = ANY($1) AND "status" = 'Open' AND "deletedAt" IS NULL
                   LIMIT $2"#,
            )
            .bind(&ids)
            .bind(MAX_OPEN_ISSUES)
            .fetch_all(pool)
            .await
            .unwrap_or_else(|error| {
                tracing::error!("DataSecurity: could not read the open issues of the stores being deleted: {error}");
                Vec::new()
            }),
            _ => Vec::new(),
        };
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedStores {
                stores,
                open_issues,
            }),
        ))
    }

    /// The deleted stores' open issues' alerts end with them.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let (Some(carried), Some(pool)) = (
            on_delete.carry_forward.take::<DeletedStores>(),
            self.deps.postgres.as_ref(),
        ) else {
            return Ok(());
        };
        let deleted: HashSet<Uuid> = rows_deleted(&carried.stores, deleted_ids)
            .into_iter()
            .filter_map(|store| Uuid::parse_str(&id_of(store, "_id")?).ok())
            .collect();
        let mut closed: BTreeMap<Uuid, Vec<ClosedIssue>> = BTreeMap::new();
        for (issue_id, project_id, store_id) in carried.open_issues {
            if deleted.contains(&store_id) {
                closed.entry(project_id).or_default().push(ClosedIssue {
                    issue_id,
                    why: DELETED_STORE_WHY.to_string(),
                });
            }
        }
        for (project_id, issues) in closed {
            // Best effort, and the issues are gone with their timeline.
            resolve_for_closed_issues(ctx.service, pool, project_id, &issues, false).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    fn row(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn refusal<T>(result: Result<T, DbError>) -> String {
        match result {
            Err(DbError::BadData(message)) => message,
            Err(other) => other.to_string(),
            Ok(_) => String::new(),
        }
    }

    #[test]
    fn a_connection_string_is_one_its_kind_is_sampled_with() {
        let read = |text: &str, of: &str| read_connection_string(&json!(text), Some(of));
        assert!(matches!(
            read(" PostgreSQL://reader:p@db/app ", kind::POSTGRESQL),
            Ok(Some(text)) if text == "PostgreSQL://reader:p@db/app"
        ));
        assert!(refusal(read("mysql://reader:p@db/app", kind::POSTGRESQL))
            .starts_with("Enter a PostgreSQL connection string"));
        assert!(
            refusal(read("postgres://reader:p@db/app", kind::OPENSEARCH))
                .starts_with("Start the cluster's address with https://")
        );
        // Data Observability's engine reads its own.
        assert!(matches!(
            read("{\"account\": \"x\"}", kind::SNOWFLAKE),
            Ok(Some(_))
        ));
        assert_eq!(
            refusal(read("redis://cache", kind::REDIS)),
            "OneUptime cannot sample a Redis store's content yet, so it takes no connection string. Leave it empty: the store is still tracked."
        );
        assert!(matches!(read("   ", kind::REDIS), Ok(None)));
        assert_eq!(
            refusal(read_connection_string(&json!(5), None)),
            "The connection string must be text."
        );
    }

    #[test]
    fn a_stores_record_takes_the_listed_values_alone() {
        let mut data = row(json!({
            "legalBasis": " Consent ",
            "dataSubjects": ["Employees", "Customers", "Employees"],
        }));
        assert!(read_record_columns(&mut data).is_ok());
        assert_eq!(
            Value::Object(data),
            json!({ "legalBasis": "Consent", "dataSubjects": ["Customers", "Employees"] })
        );
        for wrong in [
            json!({ "legalBasis": "Because" }),
            json!({ "dataSubjects": ["Customers", "Aliens"] }),
            json!({ "dataSubjects": "Customers" }),
        ] {
            assert_eq!(
                refusal(read_record_columns(&mut row(wrong))),
                RECORD_VALUE_NOT_ALLOWED
            );
        }
    }

    #[test]
    fn watched_paths_and_tables_are_kept_each_once() {
        assert_eq!(
            normalized_watched_paths(&json!(" /exports/daily/ \nraw\n\n//raw\n")),
            json!("exports/daily/\nraw")
        );
        assert_eq!(normalized_watched_paths(&json!("\n")), Value::Null);
        assert!(matches!(
            normalized_watched_tables(&json!("Account, contact;account\r\nmsdyn_workorder")),
            Ok(tables) if tables == json!(["account", "contact", "msdyn_workorder"])
        ));
        assert!(matches!(
            normalized_watched_tables(&json!([])),
            Ok(Value::Null)
        ));
        assert_eq!(
            refusal(normalized_watched_tables(&json!(["Work Order"]))),
            "\"Work Order\" is not a table's logical name. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder."
        );
    }

    #[test]
    fn the_timeline_says_what_changed_and_never_a_secret() {
        let lines = changes_on_the_timeline(&row(json!({
            "connectionString": "postgres://reader:secret@db/app",
            "environment": "Production",
            "sensitivityOverride": null,
            "isAiData": true,
            "scanProbeId": "p",
            "storeKey": "x",
        })));
        let lines: Vec<&str> = lines.iter().map(MarkdownText::as_str).collect();
        assert_eq!(
            lines,
            vec![
                "**Environment**: Production",
                "**Sensitivity Override**: As its scans find",
                "**Used For AI**: On",
                "**Scan From Probe** changed",
                "**Connection String** changed",
            ]
        );
    }

    #[test]
    fn a_write_makes_due_what_it_may_make_claimable() {
        let due = |data: Value| due_columns_made_claimable(&row(data)).unwrap_or_default();
        assert_eq!(
            due(json!({ "isTableHealthEnabled": true })),
            vec![DueColumn::TableHealth]
        );
        assert_eq!(
            due(json!({ "isContentScanEnabled": true })),
            vec![DueColumn::ContentScan]
        );
        assert_eq!(
            due(json!({ "probeConnectionVariable": "ORDERS_DB" })),
            DueColumn::ALL.to_vec()
        );
        assert_eq!(due(json!({ "isArchived": false })), DueColumn::ALL.to_vec());
        assert!(due(json!({ "scanProbeId": null, "isContentScanEnabled": false })).is_empty());
    }

    #[test]
    fn tags_are_matched_as_key_and_value() {
        assert_eq!(
            cloud_tag_values(Some(&json!({ "env": "prod", "n": 5 }))),
            vec!["env=prod".to_string()]
        );
    }
}
