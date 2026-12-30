//! Data Observability's Overview, its Issues page and how well it is working for a project
//! (`getOverview` and `getIssues` of Node's `DataObservabilityAPI.ts`,
//! `DataObservabilityIssues.ts` and `DataObservabilityQualityReader.ts`, at `9d77202ce4e`).
//!
//! The Overview and the Issues page read what needs someone where Home and the numbers beside the
//! menu entries do ([`needs_someone`]); the Issues page filters it - by kind, database, owner and
//! whether an alert is open - and pages through it. Everything is of what the reader may read.
//!
//! [`needs_someone`]: crate::data_observability::attention::needs_someone

use crate::data_observability::attention::needs_someone::read_attention;
use crate::data_observability::attention::{count, worst_first, AttentionItem, AttentionKind};
use crate::data_observability::read_scope::{
    any_of, db, iso, page_asked_for, query, row, table, ReadScope,
};
use crate::data_observability::stores::{compare_names, store_summaries, StoreSummary};
use chrono::{DateTime, Duration, Utc};
use ou_database_agent::js::is_js_uuid;
use ou_db_pg::data_check_health::DBT_TEST_CHECK_TYPE;
use ou_db_pg::last_collected::last_collected_sql;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// The most items the Overview lists; the count says how many there are in all.
const MAX_ATTENTION_ITEMS: usize = 20;
/// How many late tables, and how many recent changes, the Overview lists.
const OVERVIEW_LIST_LENGTH: usize = 10;
/// The days the Overview counts schema changes over.
const SCHEMA_CHANGE_WINDOW_IN_DAYS: i64 = 7;
/// The days without a read after which a table is unused.
const UNUSED_AFTER_DAYS: i64 = 90;
/// The most tables read to know which a narrowed reader's are.
const MAX_ASSETS_READ: u32 = 50_000;
/// The events of a table's timeline counted as schema changes.
const SCHEMA_CHANGE_EVENTS: [&str; 5] = [
    "ColumnAdded",
    "ColumnRemoved",
    "ColumnRenamed",
    "ColumnTypeChanged",
    "ColumnNullabilityChanged",
];
/// How many issues a page holds when it does not say, and at most.
const DEFAULT_ISSUES_PAGE: usize = 25;
/// As many as "Select all" reads at once.
const MAX_ISSUES_PAGE: usize = 1_000;
/// The owner filter's value for what nobody owns.
const NO_OWNER: &str = "none";
/// The most owner rows read for one page.
const MAX_OWNER_ROWS_READ: u32 = 5_000;
/// The days the quality of Data Observability is measured over.
const QUALITY_WINDOW_IN_DAYS: i64 = 30;
const MAX_QUALITY_ALERTS_READ: i64 = 5_000;
const MAX_REPORTS_READ: i64 = 1_000;

/// The tables a narrowed reader may read, dropped ones among them; none for one who may read
/// every table.
async fn readable_table_ids(
    service: &PgService,
    scope: &ReadScope<'_>,
) -> Result<Option<Vec<Uuid>>, DbError> {
    if scope.is_whole_project() {
        return Ok(None);
    }
    let found = service
        .find_by(
            table("DataAsset")?,
            query([("projectId", json!(scope.project_id.to_string()))]),
            Some(&query([("_id", json!(true))])),
            None,
            0,
            MAX_ASSETS_READ,
            scope.table_props(),
            false,
        )
        .await?;
    Ok(Some(
        found
            .rows
            .iter()
            .filter_map(|asset| row::id(asset, "_id"))
            .collect(),
    ))
}

/// Everything the Overview shows (`getOverview`).
pub async fn overview(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    now: DateTime<Utc>,
) -> Result<Value, DbError> {
    let readable = readable_table_ids(service, scope).await?;
    let project = scope.project_id;
    let tables = async {
        sqlx::query(
            r#"SELECT COUNT(*) FILTER (WHERE "isDropped" = false) AS "assets",
                      COUNT(*) FILTER (WHERE "isDropped" = true) AS "dropped",
                      COUNT(*) FILTER (WHERE "isDropped" = false AND "unreadSince" <= $3) AS "unused",
                      COALESCE(SUM("sizeInBytes") FILTER (WHERE "isDropped" = false AND "unreadSince" <= $3), 0)::float8
                        AS "unusedSize"
               FROM "DataAsset"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND ($2::uuid[] IS NULL OR "_id" = ANY($2))"#,
        )
        .bind(project)
        .bind(readable.as_deref())
        .bind(now - Duration::days(UNUSED_AFTER_DAYS))
        .fetch_one(pool)
        .await
        .map_err(db)
    };
    let events: Vec<String> = SCHEMA_CHANGE_EVENTS
        .iter()
        .map(|e| (*e).to_string())
        .collect();
    let change_count = async {
        sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "DataAssetFeed"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "dataAssetFeedEventType" = ANY($2)
                 AND "postedAt" >= $3 AND ($4::uuid[] IS NULL OR "dataAssetId" = ANY($4))"#,
        )
        .bind(project)
        .bind(&events)
        .bind(now - Duration::days(SCHEMA_CHANGE_WINDOW_IN_DAYS))
        .bind(readable.as_deref())
        .fetch_one(pool)
        .await
        .map_err(db)
    };
    let recent_changes = async {
        sqlx::query(
            r#"SELECT f."dataAssetId", f."dataAssetFeedEventType", f."feedInfoInMarkdown",
                      f."postedAt", a."assetKey", a."dataStoreName"
               FROM "DataAssetFeed" f
               LEFT JOIN "DataAsset" a ON a."_id" = f."dataAssetId" AND a."deletedAt" IS NULL
               WHERE f."projectId" = $1 AND f."deletedAt" IS NULL
                 AND f."dataAssetFeedEventType" = ANY($2)
                 AND ($3::uuid[] IS NULL OR f."dataAssetId" = ANY($3))
               ORDER BY f."postedAt" DESC NULLS LAST, f."_id" DESC
               LIMIT $4"#,
        )
        .bind(project)
        .bind(&events)
        .bind(readable.as_deref())
        .bind(OVERVIEW_LIST_LENGTH as i64)
        .fetch_all(pool)
        .await
        .map_err(db)
    };
    let (attention, stores, tables, change_count, recent_changes, set_up) = tokio::try_join!(
        read_attention(service, pool, scope, now),
        store_summaries(service, pool, scope, None, now),
        tables,
        change_count,
        recent_changes,
        async { Ok(set_up_counts(service, pool, scope).await) },
    )?;
    let mut late_tables: Vec<&AttentionItem> = attention.of(AttentionKind::TableLate).collect();
    late_tables.sort_by(|a, b| worst_first(a, b));
    // A database nobody watches needs no alerts: the ones watched do.
    let watched: Vec<&StoreSummary> = stores.iter().filter(|store| store.is_watched).collect();
    let without_alerts: Vec<&&StoreSummary> = watched
        .iter()
        .filter(|store| store.alert_monitor_count == 0)
        .collect();
    let changes = recent_changes
        .iter()
        .map(|change| -> Result<Value, sqlx::Error> {
            let text = |column: &str| change.try_get::<Option<String>, _>(column);
            Ok(json!({
                "dataAssetId": change.try_get::<Uuid, _>("dataAssetId")?.to_string(),
                "assetKey": text("assetKey")?.unwrap_or_default(),
                "dataStoreName": text("dataStoreName")?.unwrap_or_default(),
                "eventType": text("dataAssetFeedEventType")?.unwrap_or_default(),
                "feedInfoInMarkdown": text("feedInfoInMarkdown")?.unwrap_or_default(),
                "postedAt": change.try_get::<Option<DateTime<Utc>>, _>("postedAt")?.map(iso),
            }))
        })
        .collect::<Result<Vec<Value>, sqlx::Error>>()
        .map_err(db)?;
    let count = |column: &str| tables.try_get::<i64, _>(column).map_err(db);
    Ok(json!({
        "storeCount": stores.len(),
        "assetCount": count("assets")?,
        "lateAssetCount": late_tables.len(),
        "droppedAssetCount": count("dropped")?,
        "unusedAssetCount": count("unused")?,
        "unusedSizeInBytes": crate::data_observability::js::json_number(
            tables.try_get("unusedSize").map_err(db)?
        ),
        "schemaChangeCount": change_count,
        "failingStoreCount": attention.of(AttentionKind::CollectionFailed).count(),
        "lateAssets": late_tables
            .into_iter()
            .take(OVERVIEW_LIST_LENGTH)
            .map(late_table)
            .collect::<Vec<_>>(),
        "recentChanges": changes,
        "stores": stores.iter().map(|store| &store.json).collect::<Vec<_>>(),
        "attention": attention
            .items
            .iter()
            .take(MAX_ATTENTION_ITEMS)
            .map(AttentionItem::to_json)
            .collect::<Vec<_>>(),
        "attentionCount": attention.items.len(),
        "dismissedAttentionCount": attention.dismissed.len(),
        "failingCheckCount": attention.of(AttentionKind::CheckFailing).count(),
        "setup": {
            "storeCount": watched.len(),
            "storesWithAlertsCount": watched.len() - without_alerts.len(),
            "firstStoreWithoutAlertsId": without_alerts.first().map(|store| store.id.to_string()),
            "checkCount": set_up.checks,
            "pipelineCount": set_up.pipelines,
            "tableOwnerCount": set_up.table_owners,
            "ownerRuleCount": set_up.owner_rules,
        },
    }))
}

/// A late table, as the Overview lists it.
fn late_table(late: &AttentionItem) -> Value {
    json!({
        "dataAssetId": late.data_asset_id.map(|id| id.to_string()),
        "assetKey": late.name,
        "dataStoreId": late.data_store_id.map(|id| id.to_string()),
        "dataStoreName": late.place.as_deref().unwrap_or_default(),
        "lastChangedAt": late.since.map(iso),
        "updateIntervalInSeconds": late.update_interval_in_seconds,
        "overdueBySeconds": late.overdue_by_seconds,
    })
}

/// What a project has set up in Data Observability, beside its databases.
#[derive(Debug, Default)]
struct SetUp {
    /// The checks a person made: a reconciliation's own two, and dbt's tests, are not counted.
    checks: u64,
    /// The pipelines the reader may read.
    pipelines: u64,
    /// The people and teams named as owners of tables.
    table_owners: i64,
    owner_rules: i64,
}

/// Counts what is set up: what cannot be counted counts none.
async fn set_up_counts(service: &PgService, pool: &PgPool, scope: &ReadScope<'_>) -> SetUp {
    let project = json!(scope.project_id.to_string());
    let checks = count(
        service,
        "DataCheck",
        query([
            ("projectId", project.clone()),
            ("dataReconciliationId", json!({ "_type": "IsNull" })),
            (
                "checkType",
                json!({ "_type": "NotEqual", "value": DBT_TEST_CHECK_TYPE }),
            ),
        ]),
        scope.check_props(),
    );
    let pipelines = count(
        service,
        "DataPipeline",
        query([("projectId", project)]),
        scope.pipeline_props(),
    );
    let (checks, pipelines, owners) =
        tokio::join!(checks, pipelines, owner_counts(pool, scope.project_id));
    let (table_owners, owner_rules) = or_nothing("table owners", owners);
    SetUp {
        checks: or_nothing("checks", checks),
        pipelines: or_nothing("pipelines", pipelines),
        table_owners,
        owner_rules,
    }
}

fn or_nothing<T: Default>(what: &str, counted: Result<T, DbError>) -> T {
    counted.unwrap_or_else(|error| {
        tracing::error!("Data Observability: could not count {what}: {error}");
        T::default()
    })
}

/// The owners named on tables - people and teams - and the owner rules (`getOwnerCounts`).
async fn owner_counts(pool: &PgPool, project_id: Uuid) -> Result<(i64, i64), DbError> {
    sqlx::query_as(
        r#"SELECT (SELECT COUNT(*) FROM "DataAssetOwnerUser" WHERE "projectId" = $1 AND "deletedAt" IS NULL)
                  + (SELECT COUNT(*) FROM "DataAssetOwnerTeam" WHERE "projectId" = $1 AND "deletedAt" IS NULL),
                  (SELECT COUNT(*) FROM "DataAssetOwnerRule" WHERE "projectId" = $1 AND "deletedAt" IS NULL)"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .map_err(db)
}

// ---- Issues -----------------------------------------------------------------

/// What an Issues request asks for, its filters checked (`DataObservabilityIssues.readRequest`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssuesRequest {
    kinds: Option<Vec<AttentionKind>>,
    data_store_id: Option<Uuid>,
    owner: Option<String>,
    has_alert: Option<bool>,
    is_dismissed: bool,
    skip: usize,
    limit: usize,
}

impl IssuesRequest {
    /// The request `body` makes. A malformed filter is refused, never read as no filter.
    pub fn read(body: &Value) -> Result<Self, DbError> {
        let refuse = |why: &str| Err(DbError::BadData(why.to_string()));
        let given = |name: &str| body.get(name).filter(|value| !value.is_null());
        let kinds = match given("kinds") {
            None => None,
            Some(Value::Array(kinds)) if kinds.is_empty() => None,
            // A kind this server does not know - a newer page's - matches nothing, rather than
            // everything.
            Some(Value::Array(kinds)) => Some(
                AttentionKind::ALL
                    .into_iter()
                    .filter(|kind| {
                        kinds
                            .iter()
                            .any(|given| given.as_str() == Some(kind.as_str()))
                    })
                    .collect(),
            ),
            Some(_) => return refuse("Name the kinds as a list."),
        };
        let data_store_id = match given("dataStoreId") {
            None => None,
            Some(id) => match id.as_str().filter(|id| is_js_uuid(id)).map(Uuid::parse_str) {
                Some(Ok(id)) => Some(id),
                _ => return refuse("Name the database by its ID."),
            },
        };
        let owner = match given("owner") {
            None => None,
            Some(owner) => match owner.as_str().filter(|owner| is_owner_filter(owner)) {
                Some(owner) => Some(owner.to_string()),
                None => return refuse(
                    "Name the owner as \"user:<id>\" or \"team:<id>\", or \"none\" for no owner.",
                ),
            },
        };
        let has_alert = match given("alert").map(Value::as_str) {
            None => None,
            Some(Some("open")) => Some(true),
            Some(Some("none")) => Some(false),
            Some(_) => return refuse("Say whether an alert is open: \"open\" or \"none\"."),
        };
        let is_dismissed = match given("isDismissed").map(Value::as_bool) {
            None => false,
            Some(Some(is_dismissed)) => is_dismissed,
            Some(None) => {
                return refuse("Say whether to list the dismissed issues: true or false.")
            }
        };
        let (skip, limit) = page_asked_for(body, DEFAULT_ISSUES_PAGE, MAX_ISSUES_PAGE);
        Ok(Self {
            kinds,
            data_store_id,
            owner,
            has_alert,
            is_dismissed,
            skip,
            limit,
        })
    }

    /// Whether an item matches every filter.
    fn takes(&self, item: &AttentionItem, owners: Option<&OwnersByKey>) -> bool {
        self.kinds
            .as_ref()
            .is_none_or(|kinds| kinds.contains(&item.kind))
            && self.data_store_id.is_none_or(|store| {
                [item.data_store_id, item.store_of_check].contains(&Some(store))
            })
            && self.has_alert.is_none_or(|has| item.alert.is_some() == has)
            && self.owner.as_ref().is_none_or(|owner| {
                // An item nothing can own here matches no owner filter, and one whose owners could
                // not be read is never called ownerless.
                owner_key(item)
                    .and_then(|key| owners?.get(&key))
                    .is_some_and(|owners| {
                        if owner == NO_OWNER {
                            owners.is_empty()
                        } else {
                            owners.iter().any(|one| one.key() == *owner)
                        }
                    })
            })
    }
}

/// The owner filter's value: an owner's key, or no owner.
fn is_owner_filter(value: &str) -> bool {
    if value == NO_OWNER {
        return true;
    }
    matches!(value.split(':').collect::<Vec<_>>().as_slice(), ["user" | "team", id] if is_js_uuid(id))
}

/// What can be owned: a table, a pipeline, a data product.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum OwnedBy {
    Table(Uuid),
    Pipeline(Uuid),
    Product(Uuid),
}

/// What of an item has owners (`getDataAttentionOwnerKey`); none for a database or a
/// reconciliation.
fn owner_key(item: &AttentionItem) -> Option<OwnedBy> {
    item.data_product_id
        .map(OwnedBy::Product)
        .or(item.data_pipeline_id.map(OwnedBy::Pipeline))
        .or(item.data_asset_id.map(OwnedBy::Table))
}

/// Someone who owns an item.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Owner {
    is_team: bool,
    id: Uuid,
    name: String,
}

impl Owner {
    fn kind(&self) -> &'static str {
        if self.is_team {
            "team"
        } else {
            "user"
        }
    }

    fn key(&self) -> String {
        format!("{}:{}", self.kind(), self.id)
    }

    fn of(row: &PgRow, relation: &str) -> Option<Self> {
        let of = row.get(relation)?.as_object()?;
        let is_team = relation == "team" || relation == "ownerTeam";
        let name = match row::text(of, "name") {
            Some(name) => name,
            None if is_team => "",
            None => row::text(of, "email").unwrap_or_default(),
        };
        Some(Self {
            is_team,
            id: row::id(of, "_id")?,
            name: name.to_string(),
        })
    }

    fn to_json(&self) -> Value {
        json!({
            "key": self.key(), "kind": self.kind(), "id": self.id.to_string(), "name": self.name
        })
    }
}

type OwnersByKey = BTreeMap<OwnedBy, Vec<Owner>>;

/// Who owns each item that can have owners, read with the caller's own permissions
/// (`readOwners`). A kind whose owners the caller may not read leaves the whole answer unknown:
/// no owner choices, and an owner filter that finds nothing, rather than every item called
/// ownerless.
async fn read_owners<'a>(
    service: &PgService,
    items: impl Iterator<Item = &'a AttentionItem>,
    reader: &InteractionProps,
) -> Option<OwnersByKey> {
    // Every owned item is known to have none until a row says otherwise.
    let mut owners: OwnersByKey = items
        .filter_map(owner_key)
        .map(|key| (key, Vec::new()))
        .collect();
    let ids = |pick: fn(&OwnedBy) -> Option<Uuid>| -> Vec<Uuid> {
        owners.keys().filter_map(pick).collect()
    };
    let tables = ids(|key| match key {
        OwnedBy::Table(id) => Some(*id),
        _ => None,
    });
    let pipelines = ids(|key| match key {
        OwnedBy::Pipeline(id) => Some(*id),
        _ => None,
    });
    let products = ids(|key| match key {
        OwnedBy::Product(id) => Some(*id),
        _ => None,
    });
    let read = tokio::try_join!(
        owner_rows(
            service,
            "DataAssetOwnerUser",
            "dataAssetId",
            &tables,
            reader
        ),
        owner_rows(
            service,
            "DataAssetOwnerTeam",
            "dataAssetId",
            &tables,
            reader
        ),
        owner_rows(
            service,
            "DataPipelineOwnerUser",
            "dataPipelineId",
            &pipelines,
            reader
        ),
        owner_rows(
            service,
            "DataPipelineOwnerTeam",
            "dataPipelineId",
            &pipelines,
            reader
        ),
        owner_rows(service, "DataProduct", "_id", &products, reader),
    );
    let (table_users, table_teams, pipeline_users, pipeline_teams, products) = match read {
        Ok(read) => read,
        Err(error) => {
            tracing::debug!("Data Observability: the owners of the issues could not be read for this caller: {error}");
            return None;
        }
    };
    let mut take = |rows: &[PgRow], column: &str, key: fn(Uuid) -> OwnedBy, relations: &[&str]| {
        for row in rows {
            let Some(id) = row::id(row, column) else {
                continue;
            };
            let of_this = owners.entry(key(id)).or_default();
            for owner in relations
                .iter()
                .filter_map(|relation| Owner::of(row, relation))
            {
                if !of_this.iter().any(|one| one.key() == owner.key()) {
                    of_this.push(owner);
                }
            }
        }
    };
    take(&table_users, "dataAssetId", OwnedBy::Table, &["user"]);
    take(&table_teams, "dataAssetId", OwnedBy::Table, &["team"]);
    take(
        &pipeline_users,
        "dataPipelineId",
        OwnedBy::Pipeline,
        &["user"],
    );
    take(
        &pipeline_teams,
        "dataPipelineId",
        OwnedBy::Pipeline,
        &["team"],
    );
    take(
        &products,
        "_id",
        OwnedBy::Product,
        &["ownerUser", "ownerTeam"],
    );
    Some(owners)
}

async fn owner_rows(
    service: &PgService,
    table_name: &str,
    column: &str,
    ids: &[Uuid],
    reader: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let person = json!({ "_id": true, "name": true, "email": true });
    let team = json!({ "_id": true, "name": true });
    let mut select = query([(column, json!(true))]);
    if table_name == "DataProduct" {
        select.insert("ownerUser".to_string(), person);
        select.insert("ownerTeam".to_string(), team);
    } else if table_name.ends_with("OwnerTeam") {
        select.insert("team".to_string(), team);
    } else {
        select.insert("user".to_string(), person);
    }
    let found = service
        .find_by(
            table(table_name)?,
            query([(column, any_of(ids.iter().copied()))]),
            Some(&select),
            None,
            0,
            MAX_OWNER_ROWS_READ,
            reader,
            false,
        )
        .await?;
    Ok(found.rows)
}

/// A page of what needs someone, or of what somebody dismissed, worst first, filtered
/// (`getIssues`).
pub async fn issues(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    request: &IssuesRequest,
    now: DateTime<Utc>,
) -> Result<Value, DbError> {
    let (attention, stores) = tokio::try_join!(
        read_attention(service, pool, scope, now),
        store_summaries(service, pool, scope, None, now),
    )?;
    let (open, dismissed) = (&attention.items, &attention.dismissed);
    let items = if request.is_dismissed {
        dismissed
    } else {
        open
    };
    // Of both lists: whoever is picked stays a choice once all of theirs are dismissed.
    let owners = read_owners(service, open.iter().chain(dismissed), scope.reader()).await;
    let matching: Vec<&AttentionItem> = items
        .iter()
        .filter(|item| request.takes(item, owners.as_ref()))
        .collect();
    // Everyone who owns something, each once, by name.
    let mut seen = HashSet::new();
    let mut choices: Vec<&Owner> = owners
        .iter()
        .flat_map(BTreeMap::values)
        .flatten()
        .filter(|owner| seen.insert(owner.key()))
        .collect();
    choices.sort_by(|a, b| compare_names(&a.name, &b.name).then_with(|| a.key().cmp(&b.key())));
    Ok(json!({
        "items": matching
            .iter()
            .skip(request.skip)
            .take(request.limit)
            .map(|item| item.to_json())
            .collect::<Vec<_>>(),
        "count": matching.len(),
        "totalCount": items.len(),
        "dismissedCount": dismissed.len(),
        "skip": request.skip,
        "limit": request.limit,
        "stores": stores.iter().map(|store| &store.json).collect::<Vec<_>>(),
        "owners": choices.iter().map(|owner| owner.to_json()).collect::<Vec<_>>(),
    }))
}

// ---- Quality ----------------------------------------------------------------

/// One alert, as the measures read it (`DataAlertOutcome`).
#[derive(Debug, Clone, Default, PartialEq)]
struct AlertOutcome {
    feedback: Option<String>,
    had_person_action: bool,
    is_cause_confirmed: Option<bool>,
    detected_after_in_seconds: Option<i32>,
    /// It started acknowledged, as a consequence of an alert upstream: not an issue of its own.
    is_consequence: bool,
}

impl AlertOutcome {
    fn is_noise(&self) -> bool {
        matches!(self.feedback.as_deref(), Some("Expected" | "Not an Issue"))
    }
}

fn percent(part: usize, whole: usize) -> Option<f64> {
    (whole > 0).then(|| (part as f64 / whole as f64 * 1_000.0).round() / 10.0)
}

fn median(mut values: Vec<i32>) -> Option<i64> {
    values.sort_unstable();
    let middle = values.len() / 2;
    let upper = i64::from(*values.get(middle)?);
    if values.len() % 2 == 1 {
        return Some(upper);
    }
    let lower = i64::from(*values.get(middle - 1)?);
    Some(((lower + upper) as f64 / 2.0).round() as i64)
}

/// The measures of `outcomes` and the reports people made (`summarizeDataQuality`).
fn summarize_quality(
    outcomes: &[AlertOutcome],
    caught_first: &[bool],
    (collected, tables): (i64, i64),
) -> Value {
    let issues: Vec<&AlertOutcome> = outcomes.iter().filter(|o| !o.is_consequence).collect();
    let noise = issues.iter().filter(|issue| issue.is_noise()).count();
    let useful = issues
        .iter()
        .filter(|issue| {
            !issue.is_noise()
                && (issue.had_person_action || issue.feedback.as_deref() == Some("Useful"))
        })
        .count();
    let answered: Vec<bool> = issues.iter().filter_map(|o| o.is_cause_confirmed).collect();
    let weeks = QUALITY_WINDOW_IN_DAYS as f64 / 7.0;
    let number = |value: Option<f64>| value.map(crate::data_observability::js::json_number);
    let whole = |value: i64| usize::try_from(value).unwrap_or(0);
    json!({
        "windowInDays": QUALITY_WINDOW_IN_DAYS,
        "issueCount": issues.len(),
        "usefulIssuesPerWeek": number(Some((useful as f64 / weeks * 10.0).round() / 10.0)),
        "precisionPercent": number(percent(issues.len() - noise, issues.len())),
        "coveragePercent": number(percent(whole(collected), whole(tables))),
        "caughtFirstPercent": number(percent(
            caught_first.iter().filter(|first| **first).count(),
            caught_first.len(),
        )),
        "medianTimeToDetectInSeconds":
            median(issues.iter().filter_map(|issue| issue.detected_after_in_seconds).collect()),
        "causeFoundPercent":
            number(percent(answered.iter().filter(|yes| **yes).count(), answered.len())),
    })
}

/// How well Data Observability is working for a project, over the last 30 days
/// (`DataObservabilityQualityReader.read`): issues people found useful, the share not called
/// noise, the share of tables read, how often OneUptime raised a problem before someone reported
/// it, how late it saw a late table, and how often its likely cause was the real one.
pub async fn quality(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Value, DbError> {
    let since = now - Duration::days(QUALITY_WINDOW_IN_DAYS);
    let alerts = sqlx::query(
        r#"SELECT d."feedback", d."isCauseConfirmed", d."detectedAfterInSeconds",
                  d."causeAlertId" IS NOT NULL AS "isConsequence",
                  EXISTS (SELECT 1 FROM "AlertStateTimeline" t
                          WHERE t."alertId" = d."alertId" AND t."projectId" = $1
                            AND t."createdByUserId" IS NOT NULL AND t."deletedAt" IS NULL)
                    AS "hadPersonAction"
           FROM "DataAlert" d
           WHERE d."projectId" = $1 AND d."deletedAt" IS NULL AND d."createdAt" >= $2
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(since)
    .bind(MAX_QUALITY_ALERTS_READ)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let outcomes = alerts
        .iter()
        .map(|alert| {
            Ok(AlertOutcome {
                feedback: alert.try_get("feedback")?,
                had_person_action: alert.try_get("hadPersonAction")?,
                is_cause_confirmed: alert.try_get("isCauseConfirmed")?,
                detected_after_in_seconds: alert.try_get("detectedAfterInSeconds")?,
                is_consequence: alert.try_get("isConsequence")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(db)?;
    let caught_first: Vec<bool> = sqlx::query_scalar(
        r#"SELECT "wasCaughtFirst" FROM "DataIssueReport"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "createdAt" >= $2
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(since)
    .bind(MAX_REPORTS_READ)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let last_collected = last_collected_sql("asset", r#"store."tableHealthCollectedAt""#);
    let tables: (i64, i64) = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT COUNT(*) FILTER (WHERE {last_collected} >= $2), COUNT(*)
           FROM "DataAsset" asset
           LEFT JOIN "DataStore" store ON store."_id" = asset."dataStoreId"
           WHERE asset."projectId" = $1 AND asset."isDropped" = false
             AND asset."deletedAt" IS NULL"#
    )))
    .bind(project_id)
    .bind(now - Duration::days(1))
    .fetch_one(pool)
    .await
    .map_err(db)?;
    Ok(summarize_quality(&outcomes, &caught_first, tables))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_issues_filter_is_checked_before_it_is_used() {
        let read = |body: Value| IssuesRequest::read(&body);
        assert_eq!(
            read(json!({})).ok(),
            Some(IssuesRequest {
                limit: 25,
                ..IssuesRequest::default()
            })
        );
        let asked = read(json!({
            "kinds": ["Table Late", "Something New"], "alert": "none", "owner": "none",
            "dataStoreId": Uuid::nil().to_string(), "isDismissed": true, "skip": 50, "limit": 5_000,
        }));
        assert_eq!(
            asked.ok(),
            Some(IssuesRequest {
                kinds: Some(vec![AttentionKind::TableLate]),
                data_store_id: Some(Uuid::nil()),
                owner: Some("none".to_string()),
                has_alert: Some(false),
                is_dismissed: true,
                skip: 50,
                limit: 1_000,
            })
        );
        // Only a kind this server does not know: nothing matches, rather than everything.
        assert_eq!(
            read(json!({ "kinds": ["Something New"] }))
                .ok()
                .and_then(|asked| asked.kinds),
            Some(Vec::new())
        );
        for (body, why) in [
            (
                json!({ "kinds": "Table Late" }),
                "Name the kinds as a list.",
            ),
            (
                json!({ "dataStoreId": "orders" }),
                "Name the database by its ID.",
            ),
            (
                json!({ "owner": "user:ada" }),
                "Name the owner as \"user:<id>\" or \"team:<id>\", or \"none\" for no owner.",
            ),
            (
                json!({ "alert": true }),
                "Say whether an alert is open: \"open\" or \"none\".",
            ),
            (
                json!({ "isDismissed": "yes" }),
                "Say whether to list the dismissed issues: true or false.",
            ),
        ] {
            assert_eq!(
                read(body).err().map(|error| error.to_string()),
                Some(DbError::BadData(why.to_string()).to_string())
            );
        }
    }

    #[test]
    fn quality_is_measured_of_the_issues_that_are_issues() {
        let of = |feedback: Option<&str>, acted, cause, after| AlertOutcome {
            feedback: feedback.map(str::to_string),
            had_person_action: acted,
            is_cause_confirmed: cause,
            detected_after_in_seconds: after,
            is_consequence: false,
        };
        let outcomes = vec![
            of(Some("Useful"), false, Some(true), Some(60)),
            of(None, true, Some(false), Some(120)),
            of(Some("Not an Issue"), true, None, Some(600)),
            of(None, false, None, Some(90)),
            AlertOutcome {
                is_consequence: true,
                ..of(Some("Expected"), true, Some(true), Some(1))
            },
        ];
        assert_eq!(
            summarize_quality(&outcomes, &[true, false, false], (9, 10)),
            json!({
                "windowInDays": 30, "issueCount": 4, "usefulIssuesPerWeek": 0.5,
                "precisionPercent": 75, "coveragePercent": 90, "caughtFirstPercent": 33.3,
                "medianTimeToDetectInSeconds": 105, "causeFoundPercent": 50
            })
        );
        assert_eq!(
            summarize_quality(&[], &[], (0, 0)),
            json!({
                "windowInDays": 30, "issueCount": 0, "usefulIssuesPerWeek": 0,
                "precisionPercent": null, "coveragePercent": null, "caughtFirstPercent": null,
                "medianTimeToDetectInSeconds": null, "causeFoundPercent": null
            })
        );
    }

    #[test]
    fn an_item_is_found_by_its_owner() {
        let table = Uuid::from_u128(1);
        let item = |id: Uuid| AttentionItem {
            data_asset_id: Some(id),
            ..AttentionItem::new(AttentionKind::TableLate, "public.orders")
        };
        let ada = Owner {
            is_team: false,
            id: Uuid::from_u128(2),
            name: "Ada".to_string(),
        };
        let owners: OwnersByKey = [
            (OwnedBy::Table(table), vec![ada.clone()]),
            (OwnedBy::Table(Uuid::from_u128(3)), Vec::new()),
        ]
        .into_iter()
        .collect();
        let by = |owner: &str| IssuesRequest {
            owner: Some(owner.to_string()),
            ..IssuesRequest::default()
        };
        assert!(by(&ada.key()).takes(&item(table), Some(&owners)));
        assert!(!by(NO_OWNER).takes(&item(table), Some(&owners)));
        assert!(by(NO_OWNER).takes(&item(Uuid::from_u128(3)), Some(&owners)));
        // Owners that could not be read: never called ownerless.
        assert!(!by(NO_OWNER).takes(&item(table), None));
    }
}
