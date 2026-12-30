//! What needs someone in Data Observability now, worst first (Node's
//! `DataObservabilityAttentionReader.ts` and `DataObservabilityAttention.ts`, at `9d77202ce4e`):
//! what the Overview lists, the Issues page pages through and the checks' Status says.
//!
//! Seven kinds of thing need someone: a database whose collection failed, a table gone late, a
//! pipeline that failed, was stopped by its circuit breaker or is late, a check failing or unable
//! to run, a data product past its promise and a reconciliation that drifted or could not run.
//! Each names the open alert about it, when its reader may see that alert: someone has been told.
//!
//! The database names the pipelines and checks that can need someone, however many others the
//! project has, and each is then judged as its reader sees it.

use crate::data_observability::circuit_breaker::{describe_stop, read_stop_reasons, StopReason};
use crate::data_observability::issue_dismissals::{Dismissal, Dismissals, IssueId};
use crate::data_observability::pipeline_schedule::{
    data_pipeline_lateness, DataPipelineTimeliness, MAX_LATENESS_WATCH_IN_SECONDS,
};
use crate::data_observability::read_scope::{any_of, db, iso, query, row, table, ReadScope};
use crate::data_observability::stores::{compare_names, StoreSummary};
use crate::security_event_alerting::{unresolved_state_ids, SecurityRecordKind};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::data_check_health::{
    data_check_health, DataCheckHealth, DataCheckHealthFacts, CHECK_RUN_FAILED_STATUS,
    DBT_TEST_CHECK_TYPE, DBT_TEST_ERRORED_STATUS, DBT_TEST_FAILED_STATUS,
};
use ou_db_pg::record_privacy::{service_narrowing, ServiceRequest};
use ou_db_pg::{DbError, FindBy, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// The most data products and reconciliations one read takes, all of which need someone.
const MAX_RECORDS_READ: u32 = 5_000;
/// How many named records are read at once: page follows page until all are read.
const RECORDS_PER_PAGE: usize = 1_000;
/// How many open alerts are read at once: read follows read until each monitor has its first.
const ALERTS_PER_READ: u32 = 2_000;
/// The most late tables one read lists, the most overdue kept.
const MAX_LATE_TABLES_READ: u32 = 50_000;

/// A kind of thing that needs someone (`DataAttentionKind`), worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AttentionKind {
    /// A database's last collection failed.
    CollectionFailed,
    /// A pipeline's last run failed.
    PipelineFailed,
    /// A pipeline its circuit breaker stopped.
    PipelineStopped,
    /// A check failing.
    CheckFailing,
    /// A reconciliation whose sides differ.
    ReconciliationDrifted,
    /// A data product past its promise.
    DataProductLate,
    /// A table past when it usually changes.
    TableLate,
    /// A pipeline past when it usually starts.
    PipelineLate,
    /// A check whose query failed.
    CheckCouldNotRun,
    /// A reconciliation whose check failed.
    ReconciliationCouldNotRun,
}

impl AttentionKind {
    /// Every kind, worst first (`DATA_ATTENTION_KIND_ORDER`).
    pub const ALL: [Self; 10] = [
        Self::CollectionFailed,
        Self::PipelineFailed,
        Self::PipelineStopped,
        Self::CheckFailing,
        Self::ReconciliationDrifted,
        Self::DataProductLate,
        Self::TableLate,
        Self::PipelineLate,
        Self::CheckCouldNotRun,
        Self::ReconciliationCouldNotRun,
    ];

    /// The kind on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CollectionFailed => "Collection Failed",
            Self::PipelineFailed => "Pipeline Failed",
            Self::PipelineStopped => "Pipeline Stopped",
            Self::CheckFailing => "Check Failing",
            Self::ReconciliationDrifted => "Reconciliation Drifted",
            Self::DataProductLate => "Data Product Late",
            Self::TableLate => "Table Late",
            Self::PipelineLate => "Pipeline Late",
            Self::CheckCouldNotRun => "Check Could Not Run",
            Self::ReconciliationCouldNotRun => "Reconciliation Could Not Run",
        }
    }
}

/// An open alert about an item: someone has been told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttentionAlert {
    id: Uuid,
    number: Option<String>,
    title: String,
}

impl AttentionAlert {
    fn of(alert: &PgRow) -> Option<Self> {
        Some(Self {
            id: row::id(alert, "_id")?,
            number: row::text(alert, "alertNumberWithPrefix").map(str::to_string),
            title: row::text(alert, "title").unwrap_or_default().to_string(),
        })
    }

    /// The alert, as the pages read it.
    pub fn to_json(&self) -> Value {
        json!({ "alertId": self.id.to_string(), "number": self.number, "title": self.title })
    }
}

/// One thing that needs someone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttentionItem {
    /// What kind of thing.
    pub kind: AttentionKind,
    /// What it is about, by name.
    pub name: String,
    /// Where it lives: the database of a table, the table a check reads.
    pub place: Option<String>,
    /// The project's own words about it, such as a failed run's error.
    pub message: Option<String>,
    /// How long a late one has been late; 0 for every other.
    pub overdue_by_seconds: i64,
    /// Since when it has been so.
    pub since: Option<DateTime<Utc>>,
    /// The database it is about.
    pub data_store_id: Option<Uuid>,
    /// The table it is about.
    pub data_asset_id: Option<Uuid>,
    /// The pipeline it is about.
    pub data_pipeline_id: Option<Uuid>,
    /// The check it is about.
    pub data_check_id: Option<Uuid>,
    /// The data product it is about.
    pub data_product_id: Option<Uuid>,
    /// The reconciliation it is about.
    pub data_reconciliation_id: Option<Uuid>,
    /// The open alert about it that its reader may see.
    pub alert: Option<AttentionAlert>,
    /// Who dismissed it, and when.
    pub dismissal: Option<Dismissal>,
}

impl AttentionItem {
    fn new(kind: AttentionKind, name: &str) -> Self {
        Self {
            kind,
            name: name.to_string(),
            place: None,
            message: None,
            overdue_by_seconds: 0,
            since: None,
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: None,
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
            alert: None,
            dismissal: None,
        }
    }

    /// Which issue it is: what a dismissal of it names.
    pub fn issue(&self) -> Option<IssueId> {
        let record = match self.kind {
            AttentionKind::CollectionFailed => self.data_store_id,
            AttentionKind::TableLate => self.data_asset_id,
            AttentionKind::PipelineFailed
            | AttentionKind::PipelineStopped
            | AttentionKind::PipelineLate => self.data_pipeline_id,
            AttentionKind::CheckFailing | AttentionKind::CheckCouldNotRun => self.data_check_id,
            AttentionKind::DataProductLate => self.data_product_id,
            AttentionKind::ReconciliationDrifted | AttentionKind::ReconciliationCouldNotRun => {
                self.data_reconciliation_id
            }
        };
        record.map(|record| IssueId {
            kind: self.kind,
            record,
        })
    }

    /// The item, as the pages read it.
    pub fn to_json(&self) -> Value {
        let id = |id: Option<Uuid>| id.map(|id| id.to_string());
        json!({
            "id": self.issue().map(|issue| issue.to_string()),
            "kind": self.kind.as_str(),
            "name": self.name,
            "where": self.place,
            "message": self.message,
            "overdueBySeconds": self.overdue_by_seconds,
            "since": self.since.map(iso),
            "dataStoreId": id(self.data_store_id),
            "dataAssetId": id(self.data_asset_id),
            "dataPipelineId": id(self.data_pipeline_id),
            "dataCheckId": id(self.data_check_id),
            "dataProductId": id(self.data_product_id),
            "dataReconciliationId": id(self.data_reconciliation_id),
            "alert": self.alert.as_ref().map(AttentionAlert::to_json),
            "dismissal": self.dismissal.as_ref().map(Dismissal::to_json),
        })
    }
}

/// Worst first: by kind, then the most overdue, then what has been so longest, then by name
/// (`sortDataAttentionItems`).
pub fn sort_attention_items(items: &mut [AttentionItem]) {
    items.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| b.overdue_by_seconds.cmp(&a.overdue_by_seconds))
            .then_with(|| since_or_never(a.since).cmp(&since_or_never(b.since)))
            .then_with(|| compare_names(&a.name, &b.name))
    });
}

fn since_or_never(since: Option<DateTime<Utc>>) -> i64 {
    since.map_or(i64::MAX, |since| since.timestamp_millis())
}

/// A table past when it usually changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LateTable {
    /// The table.
    pub data_asset_id: Uuid,
    /// Its `schema.table` key.
    pub asset_key: String,
    /// Its database.
    pub data_store_id: Option<Uuid>,
    /// Its database's name.
    pub data_store_name: String,
    /// When it last changed.
    pub last_changed_at: Option<DateTime<Utc>>,
    /// How often it usually changes.
    pub update_interval_in_seconds: Option<i64>,
    /// How long it has been late.
    pub overdue_by_seconds: i64,
}

impl LateTable {
    /// The table, as the Overview lists it.
    pub fn to_json(&self) -> Value {
        json!({
            "dataAssetId": self.data_asset_id.to_string(),
            "assetKey": self.asset_key,
            "dataStoreId": self.data_store_id.map(|id| id.to_string()),
            "dataStoreName": self.data_store_name,
            "lastChangedAt": self.last_changed_at.map(iso),
            "updateIntervalInSeconds": self.update_interval_in_seconds,
            "overdueBySeconds": self.overdue_by_seconds,
        })
    }
}

/// How long a table has been late now: past twice its usual interval, or the interval and a
/// quarter of an hour when that is longer (`getDataAssetFreshness`); none while it is not. A view
/// holds no rows of its own, and is never late.
pub(crate) fn late_by_seconds(
    kind: Option<&str>,
    last_changed_at: Option<DateTime<Utc>>,
    update_interval_in_seconds: Option<i64>,
    now: DateTime<Utc>,
) -> Option<i64> {
    if kind == Some("View") {
        return None;
    }
    let interval = update_interval_in_seconds.filter(|interval| *interval > 0)?;
    let allowed = (interval * 2).max(interval + 15 * 60);
    let late_at = last_changed_at? + Duration::seconds(allowed);
    let overdue = (now.timestamp_millis() - late_at.timestamp_millis()).div_euclid(1_000);
    (overdue > 0).then_some(overdue)
}

/// The late tables the reader may read, most overdue first (`readLateTables`): found by when each
/// goes late, so none of the rest is read.
pub async fn read_late_tables(
    service: &PgService,
    scope: &ReadScope<'_>,
    now: DateTime<Utc>,
) -> Result<Vec<LateTable>, DbError> {
    let found = service
        .find_by(
            table("DataAsset")?,
            query([
                ("projectId", json!(scope.project_id.to_string())),
                ("isDropped", json!(false)),
                (
                    "lateAt",
                    json!({ "_type": "LessThanOrEqual", "value": iso(now - Duration::seconds(1)) }),
                ),
            ]),
            Some(&columns(&[
                "_id",
                "assetKey",
                "assetKind",
                "dataStoreId",
                "dataStoreName",
                "lastChangedAt",
                "updateIntervalInSeconds",
            ])),
            Some(&query([("lateAt", json!("ASC"))])),
            0,
            MAX_LATE_TABLES_READ,
            scope.table_props(),
            false,
        )
        .await?;
    let mut tables: Vec<LateTable> = found
        .rows
        .iter()
        .filter_map(|asset| {
            let last_changed_at = row::time(asset, "lastChangedAt");
            let interval = row::int(asset, "updateIntervalInSeconds");
            Some(LateTable {
                data_asset_id: row::id(asset, "_id")?,
                asset_key: row::text(asset, "assetKey").unwrap_or_default().to_string(),
                data_store_id: row::id(asset, "dataStoreId"),
                data_store_name: row::text(asset, "dataStoreName")
                    .unwrap_or_default()
                    .to_string(),
                last_changed_at,
                update_interval_in_seconds: interval,
                overdue_by_seconds: late_by_seconds(
                    row::text(asset, "assetKind"),
                    last_changed_at,
                    interval,
                    now,
                )?,
            })
        })
        .collect();
    tables.sort_by(|a, b| {
        b.overdue_by_seconds
            .cmp(&a.overdue_by_seconds)
            .then_with(|| since_or_never(a.last_changed_at).cmp(&since_or_never(b.last_changed_at)))
            .then_with(|| compare_names(&a.asset_key, &b.asset_key))
    });
    Ok(tables)
}

/// A select of `names`.
pub(crate) fn columns(names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .map(|name| ((*name).to_string(), json!(true)))
        .collect()
}

/// The rows a source read, or none: one that cannot be read is left out of the answer, never the
/// reason it fails.
fn rows_or_nothing(what: &str, read: Result<Vec<PgRow>, DbError>) -> Vec<PgRow> {
    read.unwrap_or_else(|error| {
        tracing::error!("Data Observability: could not read {what}: {error}");
        Vec::new()
    })
}

/// The rows `conditions` names of a table, as `props` may read them.
pub(crate) async fn find(
    service: &PgService,
    table_name: &str,
    conditions: Map<String, Value>,
    select: &Map<String, Value>,
    sort: Option<(&str, &str)>,
    limit: u32,
    props: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    let sort = sort.map(|(column, order)| query([(column, json!(order))]));
    let found = service
        .find_by(
            table(table_name)?,
            conditions,
            Some(select),
            sort.as_ref(),
            0,
            limit,
            props,
            false,
        )
        .await?;
    Ok(found.rows)
}

/// The records `ids` of a table of the project, each of them that `props` may read.
async fn find_named(
    service: &PgService,
    table_name: &str,
    project_id: Uuid,
    ids: &[Uuid],
    select: &Map<String, Value>,
    props: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    let mut found = Vec::with_capacity(ids.len());
    for page in ids.chunks(RECORDS_PER_PAGE) {
        let named = query([
            ("projectId", json!(project_id.to_string())),
            ("_id", any_of(page.iter().copied())),
        ]);
        let limit = u32::try_from(page.len()).unwrap_or(u32::MAX);
        found.extend(find(service, table_name, named, select, None, limit, props).await?);
    }
    Ok(found)
}

/// How many records of a table `conditions` names, of those `props` may read.
async fn count(
    service: &PgService,
    table_name: &str,
    conditions: Map<String, Value>,
    props: &InteractionProps,
) -> Result<u64, DbError> {
    let counted = service
        .count_by(table(table_name)?, conditions, None, props, false)
        .await?;
    Ok(counted.count)
}

/// How many records a source has, or 0: one that cannot be counted is left out of the answer,
/// never the reason it fails.
fn count_or_nothing(what: &str, counted: Result<u64, DbError>) -> u64 {
    counted.unwrap_or_else(|error| {
        tracing::error!("Data Observability: could not count {what}: {error}");
        0
    })
}

/// The states of an alert that is open.
async fn open_alert_states(service: &PgService, project_id: Uuid) -> Result<Vec<Uuid>, DbError> {
    let states = unresolved_state_ids(service, SecurityRecordKind::Alert, project_id)
        .await
        .map_err(DbError::Database)?;
    Ok(states
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect())
}

/// The open alerts `conditions` names that the reader may see, oldest first: read as OneUptime,
/// and held to the private ones that are the reader's. A run of OneUptime's own sees those that
/// are not private.
pub(crate) async fn open_alerts(
    service: &PgService,
    project_id: Uuid,
    mut conditions: Map<String, Value>,
    select: &Map<String, Value>,
    limit: u32,
    reader: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    let states = open_alert_states(service, project_id).await?;
    conditions.insert("projectId".to_string(), json!(project_id.to_string()));
    conditions.insert("currentAlertStateId".to_string(), any_of(states));
    let mut find = FindBy::new(conditions, InteractionProps::root());
    find.select = Some(select.clone());
    find.sort = Some(query([("createdAt", json!("ASC"))]));
    find.limit = limit;
    let public = InteractionProps::public();
    let seen_by = if reader.is_root { &public } else { reader };
    find.narrowed_by = service_narrowing("Alert", seen_by, ServiceRequest::Find);
    Ok(service.find_with(table("Alert")?, find).await?.rows)
}

/// How a check stands now, with the open alert that says so (`DataCheckHealthAnswer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckHealth {
    /// Its health.
    pub health: DataCheckHealth,
    /// The open alert of its monitor the reader may see.
    pub alert: Option<AttentionAlert>,
}

/// The columns a check's health is read from.
pub(crate) const CHECK_HEALTH_COLUMNS: [&str; 6] = [
    "_id",
    "checkType",
    "isEnabled",
    "lastRunAt",
    "lastRunStatus",
    "monitorId",
];

/// The oldest open alert of each of these checks' monitors that the reader may see: what was told
/// of first.
async fn open_alerts_by_monitor(
    service: &PgService,
    project_id: Uuid,
    checks: &[PgRow],
    reader: &InteractionProps,
) -> Result<HashMap<Uuid, AttentionAlert>, DbError> {
    let mut asked: HashSet<Uuid> = checks
        .iter()
        .filter_map(|check| row::id(check, "monitorId"))
        .collect();
    let select = columns(&["_id", "title", "alertNumberWithPrefix", "monitorId"]);
    let mut by_monitor = HashMap::new();
    while !asked.is_empty() {
        let named = query([("monitorId", any_of(asked.iter().copied()))]);
        let alerts =
            open_alerts(service, project_id, named, &select, ALERTS_PER_READ, reader).await?;
        for alert in &alerts {
            if let (Some(monitor), Some(told)) =
                (row::id(alert, "monitorId"), AttentionAlert::of(alert))
            {
                by_monitor.entry(monitor).or_insert(told);
            }
        }
        // A full read may have left out the alerts of the monitors it says nothing of, so those
        // are asked about again.
        let before = asked.len();
        asked.retain(|monitor| !by_monitor.contains_key(monitor));
        if alerts.len() < ALERTS_PER_READ as usize || asked.len() == before {
            break;
        }
    }
    Ok(by_monitor)
}

/// How each check stands now (`getCheckHealth`): failing when an alert of its monitor is open that
/// the reader may see, else as its last run went. Fails when the alerts cannot be read, for who
/// must not take that for none being open.
pub(crate) async fn check_health(
    service: &PgService,
    project_id: Uuid,
    checks: &[PgRow],
    reader: &InteractionProps,
) -> Result<HashMap<Uuid, CheckHealth>, DbError> {
    let open = open_alerts_by_monitor(service, project_id, checks, reader).await?;
    Ok(health_given(checks, &open))
}

/// [`check_health`], of the alerts that could be read: none when none could.
async fn check_health_as_far_as_known(
    service: &PgService,
    project_id: Uuid,
    checks: &[PgRow],
    reader: &InteractionProps,
) -> HashMap<Uuid, CheckHealth> {
    let open = open_alerts_by_monitor(service, project_id, checks, reader)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(
                "Data Observability: could not read the open alerts of checks: {error}"
            );
            HashMap::new()
        });
    health_given(checks, &open)
}

fn health_given(
    checks: &[PgRow],
    open_by_monitor: &HashMap<Uuid, AttentionAlert>,
) -> HashMap<Uuid, CheckHealth> {
    checks
        .iter()
        .filter_map(|check| {
            let monitor = row::id(check, "monitorId");
            let alert = monitor
                .and_then(|monitor| open_by_monitor.get(&monitor))
                .cloned();
            let health = data_check_health(DataCheckHealthFacts {
                is_enabled: check.get("isEnabled").and_then(Value::as_bool),
                has_run: row::text(check, "lastRunAt").is_some(),
                last_run_status: row::text(check, "lastRunStatus"),
                is_dbt_test: row::text(check, "checkType") == Some(DBT_TEST_CHECK_TYPE),
                has_alert: monitor.is_some(),
                has_open_alert: alert.is_some(),
            });
            Some((row::id(check, "_id")?, CheckHealth { health, alert }))
        })
        .collect()
}

/// How each of these checks stands now, of those the reader may read (the `checks/health` route):
/// one they may not read is left out, as one of another project is.
pub async fn health_of_checks(
    service: &PgService,
    scope: &ReadScope<'_>,
    ids: &[Uuid],
) -> Result<BTreeMap<String, Value>, DbError> {
    let checks = find(
        service,
        "DataCheck",
        query([
            ("projectId", json!(scope.project_id.to_string())),
            ("_id", any_of(ids.iter().copied())),
        ]),
        &columns(&CHECK_HEALTH_COLUMNS),
        None,
        u32::try_from(ids.len()).unwrap_or(u32::MAX),
        scope.check_props(),
    )
    .await?;
    let answers =
        check_health_as_far_as_known(service, scope.project_id, &checks, scope.reader()).await;
    Ok(answers
        .into_iter()
        .map(|(id, answer)| {
            let alert = answer.alert.as_ref().map(AttentionAlert::to_json);
            (
                id.to_string(),
                json!({ "health": answer.health.as_str(), "alert": alert }),
            )
        })
        .collect())
}

/// What needs someone, with what it was worked out from (`DataObservabilityAttention`).
#[derive(Debug, Clone, Default)]
pub struct Attention {
    /// Every item nobody dismissed, worst first.
    pub items: Vec<AttentionItem>,
    /// The ones somebody did, worst first.
    pub dismissed: Vec<AttentionItem>,
    /// The checks failing, dismissed or not.
    pub failing_check_count: usize,
    /// The checks a person made: a reconciliation's own two, and dbt's tests, are not counted.
    pub check_count: u64,
    /// The pipelines the reader may read.
    pub pipeline_count: u64,
    /// The database of each check told of: what Issues' database filter matches a check by.
    pub store_by_check: HashMap<Uuid, Uuid>,
}

/// Reads what needs someone (`DataObservabilityAttentionReader.read`): of the databases and late
/// tables given, and the pipelines, checks, data products and reconciliations read beside them.
pub async fn read_attention(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    stores: &[StoreSummary],
    late_tables: &[LateTable],
    now: DateTime<Utc>,
) -> Attention {
    let project = json!(scope.project_id.to_string());
    let root = InteractionProps::root();
    let product_columns = columns(&["_id", "name", "statusChangedAt"]);
    let reconciliation_columns =
        columns(&["_id", "name", "status", "statusMessage", "statusChangedAt"]);
    let (dismissals, pipelines, pipeline_count, checks, check_count, products, reconciliations) = tokio::join!(
        Dismissals::as_far_as_known(pool, scope.project_id),
        read_pipelines(service, pool, scope, now),
        count(
            service,
            "DataPipeline",
            query([("projectId", project.clone())]),
            scope.pipeline_props(),
        ),
        read_checks(service, pool, scope),
        count(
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
        ),
        find(
            service,
            "DataProduct",
            query([("projectId", project.clone()), ("status", json!("Late"))]),
            &product_columns,
            None,
            MAX_RECORDS_READ,
            &root,
        ),
        find(
            service,
            "DataReconciliation",
            query([
                ("projectId", project.clone()),
                (
                    "status",
                    json!({ "_type": "Includes", "value": ["Drifted", "Failed"] }),
                ),
            ]),
            &reconciliation_columns,
            None,
            MAX_RECORDS_READ,
            &root,
        ),
    );
    let (pipelines, readable_stop_tables) = pipelines;
    let mut attention = Attention {
        check_count: count_or_nothing("checks", check_count),
        pipeline_count: count_or_nothing("pipelines", pipeline_count),
        ..Attention::default()
    };
    let items = &mut attention.items;
    for store in stores {
        if store.is_watched && store.status.as_deref() == Some("Failed") {
            items.push(AttentionItem {
                place: Some(store.kind.clone()).filter(|kind| !kind.is_empty()),
                message: store.message.clone(),
                since: store.collected_at,
                data_store_id: Some(store.id),
                ..AttentionItem::new(AttentionKind::CollectionFailed, &store.name)
            });
        }
    }
    for late in late_tables {
        items.push(AttentionItem {
            place: Some(late.data_store_name.clone()).filter(|name| !name.is_empty()),
            overdue_by_seconds: late.overdue_by_seconds,
            since: late.last_changed_at,
            data_asset_id: Some(late.data_asset_id),
            data_store_id: late.data_store_id,
            ..AttentionItem::new(AttentionKind::TableLate, &late.asset_key)
        });
    }
    for pipeline in &pipelines {
        items.extend(pipeline_item(pipeline, readable_stop_tables.as_ref(), now));
    }
    let health =
        check_health_as_far_as_known(service, scope.project_id, &checks, scope.reader()).await;
    for check in &checks {
        let Some(id) = row::id(check, "_id") else {
            continue;
        };
        let Some(answer) = health.get(&id) else {
            continue;
        };
        if let Some(store) = row::id(check, "dataStoreId") {
            attention.store_by_check.insert(id, store);
        }
        let kind = match answer.health {
            DataCheckHealth::Failing => {
                attention.failing_check_count += 1;
                AttentionKind::CheckFailing
            }
            DataCheckHealth::CouldNotRun => AttentionKind::CheckCouldNotRun,
            _ => continue,
        };
        items.push(AttentionItem {
            place: check
                .get("dataAsset")
                .and_then(Value::as_object)
                .and_then(|asset| row::text(asset, "assetKey"))
                .map(str::to_string),
            message: row::text(check, "lastRunMessage").map(str::to_string),
            since: row::time(check, "lastRunAt"),
            data_check_id: Some(id),
            data_asset_id: row::id(check, "dataAssetId"),
            alert: answer.alert.clone(),
            ..AttentionItem::new(kind, row::text(check, "name").unwrap_or_default())
        });
    }
    for product in &rows_or_nothing("data products", products) {
        items.push(AttentionItem {
            since: row::time(product, "statusChangedAt"),
            data_product_id: row::id(product, "_id"),
            ..AttentionItem::new(
                AttentionKind::DataProductLate,
                row::text(product, "name").unwrap_or_default(),
            )
        });
    }
    for reconciliation in &rows_or_nothing("reconciliations", reconciliations) {
        let kind = if row::text(reconciliation, "status") == Some("Drifted") {
            AttentionKind::ReconciliationDrifted
        } else {
            AttentionKind::ReconciliationCouldNotRun
        };
        items.push(AttentionItem {
            message: row::text(reconciliation, "statusMessage").map(str::to_string),
            since: row::time(reconciliation, "statusChangedAt"),
            data_reconciliation_id: row::id(reconciliation, "_id"),
            ..AttentionItem::new(kind, row::text(reconciliation, "name").unwrap_or_default())
        });
    }
    add_open_alerts(service, pool, scope, items).await;
    sort_attention_items(items);
    for item in items.iter_mut() {
        item.dismissal = item.issue().and_then(|issue| dismissals.of(issue)).cloned();
    }
    (attention.dismissed, attention.items) = std::mem::take(items)
        .into_iter()
        .partition(|item| item.dismissal.is_some());
    attention
}

/// The pipelines that can need someone, as the reader may read them: stopped by the circuit
/// breaker, failed, or due before `now`, of those not retired. [`pipeline_item`] says which do.
async fn pipelines_that_can_need_someone(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    now: DateTime<Utc>,
) -> Result<Vec<PgRow>, DbError> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataPipeline"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND ("circuitBreakerStoppedAt" >= $3
                  OR ("lastRunState" IN ('FAIL', 'ABORT')
                      AND ("lastRunStartedAt" IS NULL OR "lastRunStartedAt" >= $3))
                  OR ("lastRunStartedAt" >= $3
                      AND "lastRunStartedAt"
                          + "expectedRunIntervalInSeconds" * INTERVAL '1 second' < $2))"#,
    )
    .bind(scope.project_id)
    .bind(now)
    .bind(now - Duration::seconds(MAX_LATENESS_WATCH_IN_SECONDS))
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let readable = if scope.is_whole_project() {
        ids
    } else {
        let readable = find_named(
            service,
            "DataPipeline",
            scope.project_id,
            &ids,
            &columns(&["_id"]),
            scope.pipeline_props(),
        )
        .await?;
        readable
            .iter()
            .filter_map(|pipeline| row::id(pipeline, "_id"))
            .collect()
    };
    // As OneUptime: why a breaker stopped a pipeline names tables, so no role reads that column,
    // and [`pipeline_item`] leaves out the tables this reader may not read.
    find_named(
        service,
        "DataPipeline",
        scope.project_id,
        &readable,
        &columns(&[
            "_id",
            "jobName",
            "jobNamespace",
            "lastRunState",
            "lastRunStartedAt",
            "lastRunEndedAt",
            "lastFailureAt",
            "lastErrorMessage",
            "expectedRunIntervalInSeconds",
            "circuitBreakerStoppedAt",
            "circuitBreakerReasons",
        ]),
        &InteractionProps::root(),
    )
    .await
}

/// The pipelines that can need someone, and of the tables their stops name, the ones the reader
/// may read; none when they may read every one.
async fn read_pipelines(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    now: DateTime<Utc>,
) -> (Vec<PgRow>, Option<HashSet<Uuid>>) {
    let pipelines = pipelines_that_can_need_someone(service, pool, scope, now).await;
    let pipelines = rows_or_nothing("pipelines", pipelines);
    if scope.is_whole_project() {
        return (pipelines, None);
    }
    let named: HashSet<Uuid> = pipelines
        .iter()
        .filter(|pipeline| row::text(pipeline, "circuitBreakerStoppedAt").is_some())
        .flat_map(|pipeline| read_stop_reasons(pipeline.get("circuitBreakerReasons")))
        .map(|reason| reason.data_asset_id)
        .collect();
    let named: Vec<Uuid> = named.into_iter().collect();
    // A read that fails names no table: never one the reader may not read.
    let readable = scope
        .readable_tables(service, &named)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(
                "Data Observability: could not read the tables of stopped pipelines: {error}"
            );
            HashSet::new()
        });
    (pipelines, Some(readable))
}

/// The checks that can be failing or unable to run, of `tables` when they are given, as the reader
/// may read them. The database names them: a check whose last run failed, or with an alert open.
/// How each stands is then worked out as its reader sees it, who may not see every alert. A
/// reconciliation's two checks are told of as the reconciliation.
pub(crate) async fn checks_that_can_need_someone(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    tables: Option<&[Uuid]>,
    select: &Map<String, Value>,
) -> Result<Vec<PgRow>, DbError> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataCheck"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled"
             AND "dataReconciliationId" IS NULL
             AND ($2::uuid[] IS NULL OR "dataAssetId" = ANY($2))
             AND ("lastRunStatus" = ANY($3)
                  OR "monitorId" IN (SELECT "monitorId" FROM "Alert"
                                     WHERE "projectId" = $1 AND "deletedAt" IS NULL
                                       AND "monitorId" IS NOT NULL
                                       AND "currentAlertStateId" = ANY($4)))"#,
    )
    .bind(scope.project_id)
    .bind(tables)
    .bind([
        CHECK_RUN_FAILED_STATUS,
        DBT_TEST_FAILED_STATUS,
        DBT_TEST_ERRORED_STATUS,
    ])
    .bind(open_alert_states(service, scope.project_id).await?)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    find_named(
        service,
        "DataCheck",
        scope.project_id,
        &ids,
        select,
        scope.check_props(),
    )
    .await
}

/// The checks that can need someone, as they are told of (`readChecks`).
async fn read_checks(service: &PgService, pool: &PgPool, scope: &ReadScope<'_>) -> Vec<PgRow> {
    let mut select = columns(&CHECK_HEALTH_COLUMNS);
    select.extend(columns(&[
        "name",
        "dataAssetId",
        "dataStoreId",
        "lastRunMessage",
    ]));
    select.insert("dataAsset".to_string(), json!({ "assetKey": true }));
    let checks = checks_that_can_need_someone(service, pool, scope, None, &select).await;
    let mut checks = rows_or_nothing("checks", checks);
    checks.sort_by_key(|check| row::id(check, "_id"));
    checks
}

/// A pipeline whose last run failed, or that has not started when it usually has - or, before
/// either, one its circuit breaker stopped: the stop explains a run that failed or did not start,
/// so the pipeline is told of once, as stopped (`getPipelineItems`). Nothing is told of a month
/// on. A stop names a reason about a table its reader may read, and never one they may not.
fn pipeline_item(
    pipeline: &PgRow,
    readable_stop_tables: Option<&HashSet<Uuid>>,
    now: DateTime<Utc>,
) -> Option<AttentionItem> {
    let id = row::id(pipeline, "_id")?;
    let job = row::text(pipeline, "jobName");
    let namespace = row::text(pipeline, "jobNamespace");
    let of_kind = |kind| AttentionItem {
        place: job.and(namespace).map(str::to_string),
        data_pipeline_id: Some(id),
        ..AttentionItem::new(kind, job.or(namespace).unwrap_or_default())
    };
    let is_retired = |at: DateTime<Utc>| {
        now.timestamp_millis() - at.timestamp_millis() > MAX_LATENESS_WATCH_IN_SECONDS * 1_000
    };
    let started_at = row::time(pipeline, "lastRunStartedAt");
    if let Some(stopped_at) = row::time(pipeline, "circuitBreakerStoppedAt") {
        if is_retired(stopped_at) {
            return None;
        }
        let reasons: Vec<StopReason> = read_stop_reasons(pipeline.get("circuitBreakerReasons"))
            .into_iter()
            .filter(|reason| {
                readable_stop_tables.is_none_or(|tables| tables.contains(&reason.data_asset_id))
            })
            .collect();
        return Some(AttentionItem {
            message: describe_stop(&reasons),
            since: Some(stopped_at),
            ..of_kind(AttentionKind::PipelineStopped)
        });
    }
    if matches!(row::text(pipeline, "lastRunState"), Some("FAIL" | "ABORT")) {
        if started_at.is_some_and(is_retired) {
            return None;
        }
        return Some(AttentionItem {
            message: row::text(pipeline, "lastErrorMessage").map(str::to_string),
            since: row::time(pipeline, "lastFailureAt")
                .or_else(|| row::time(pipeline, "lastRunEndedAt"))
                .or(started_at),
            ..of_kind(AttentionKind::PipelineFailed)
        });
    }
    let lateness = data_pipeline_lateness(
        started_at,
        row::int(pipeline, "expectedRunIntervalInSeconds"),
        now,
    );
    (lateness.timeliness == DataPipelineTimeliness::Late).then(|| AttentionItem {
        overdue_by_seconds: lateness.overdue_by_seconds,
        since: lateness.late_at,
        ..of_kind(AttentionKind::PipelineLate)
    })
}

/// What an open alert is looked for by: a table, a pipeline, or a database's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Subject {
    Table(Uuid),
    Pipeline(Uuid),
    Database(Uuid),
}

/// An alert, and the table, pipeline or store it is about.
type AlertSubjectRow = (Uuid, Option<Uuid>, Option<Uuid>, Option<Uuid>);

fn subject_of(item: &AttentionItem) -> Option<Subject> {
    match item.kind {
        AttentionKind::TableLate => item.data_asset_id.map(Subject::Table),
        AttentionKind::PipelineFailed | AttentionKind::PipelineLate => {
            item.data_pipeline_id.map(Subject::Pipeline)
        }
        AttentionKind::CollectionFailed => item.data_store_id.map(Subject::Database),
        _ => None,
    }
}

/// The open alerts about any of `subjects`, the oldest first. A database's own alert is not one
/// about a table of it.
async fn open_alerts_about(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    subjects: &HashSet<Subject>,
) -> Result<Vec<AlertSubjectRow>, DbError> {
    let ids = |pick: fn(&Subject) -> Option<Uuid>| -> Vec<Uuid> {
        subjects.iter().filter_map(pick).collect()
    };
    sqlx::query_as(
        r#"SELECT told."alertId", told."dataAssetId", told."dataPipelineId", told."dataStoreId"
           FROM "DataAlert" told
           JOIN "Alert" alert_row ON alert_row."_id" = told."alertId"
             AND alert_row."deletedAt" IS NULL AND alert_row."currentAlertStateId" = ANY($5)
           WHERE told."projectId" = $1 AND told."deletedAt" IS NULL
             AND (told."dataAssetId" = ANY($2) OR told."dataPipelineId" = ANY($3)
                  OR (told."dataStoreId" = ANY($4) AND told."dataAssetId" IS NULL))
           ORDER BY told."createdAt""#,
    )
    .bind(project_id)
    .bind(ids(|subject| match subject {
        Subject::Table(id) => Some(*id),
        _ => None,
    }))
    .bind(ids(|subject| match subject {
        Subject::Pipeline(id) => Some(*id),
        _ => None,
    }))
    .bind(ids(|subject| match subject {
        Subject::Database(id) => Some(*id),
        _ => None,
    }))
    .bind(open_alert_states(service, project_id).await?)
    .fetch_all(pool)
    .await
    .map_err(db)
}

/// The open alert about each table, pipeline and database told of, as the data alerts record what
/// each alert is about (`addOpenAlerts`): only one the reader may see.
async fn add_open_alerts(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    items: &mut [AttentionItem],
) {
    let subjects: HashSet<Subject> = items
        .iter()
        .filter(|item| item.alert.is_none())
        .filter_map(subject_of)
        .collect();
    if subjects.is_empty() {
        return;
    }
    let rows = match open_alerts_about(service, pool, scope.project_id, &subjects).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!("Data Observability: could not read data alerts: {error}");
            return;
        }
    };
    let select = columns(&["_id", "title", "alertNumberWithPrefix"]);
    let mut open: HashMap<Uuid, AttentionAlert> = HashMap::new();
    for page in rows.chunks(RECORDS_PER_PAGE) {
        let named = query([("_id", any_of(page.iter().map(|(alert, ..)| *alert)))]);
        let limit = u32::try_from(page.len()).unwrap_or(u32::MAX);
        let read = open_alerts(
            service,
            scope.project_id,
            named,
            &select,
            limit,
            scope.reader(),
        )
        .await;
        open.extend(
            rows_or_nothing("open alerts", read)
                .iter()
                .filter_map(AttentionAlert::of)
                .map(|alert| (alert.id, alert)),
        );
    }
    // The oldest open alert about each subject: what was told of first.
    let mut by_subject: HashMap<Subject, &AttentionAlert> = HashMap::new();
    for (alert, asset, pipeline, store) in &rows {
        let Some(alert) = open.get(alert) else {
            continue;
        };
        for subject in [
            asset.map(Subject::Table),
            pipeline.map(Subject::Pipeline),
            store.filter(|_| asset.is_none()).map(Subject::Database),
        ]
        .into_iter()
        .flatten()
        {
            by_subject.entry(subject).or_insert(alert);
        }
    }
    for item in items.iter_mut().filter(|item| item.alert.is_none()) {
        item.alert = subject_of(item)
            .and_then(|subject| by_subject.get(&subject))
            .map(|alert| (*alert).clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn pipeline(value: Value) -> PgRow {
        let mut row = value.as_object().cloned().unwrap_or_default();
        row.insert("_id".to_string(), json!(Uuid::nil().to_string()));
        row.insert("jobName".to_string(), json!("load_orders"));
        row.insert("jobNamespace".to_string(), json!("airflow"));
        row
    }

    const NOW: &str = "2026-12-17T12:00:00Z";

    #[test]
    fn a_pipeline_is_told_of_once() {
        let now = at(NOW);
        let table = Uuid::new_v4();
        let stopped = pipeline(json!({
            "lastRunState": "FAIL", "lastRunStartedAt": "2026-12-17T11:00:00Z",
            "circuitBreakerStoppedAt": "2026-12-17T11:30:00Z",
            "circuitBreakerReasons": [
                { "kind": "Check Failing", "dataAssetId": table, "table": "public.orders",
                  "database": "Shop", "check": "orders_not_null" },
                { "kind": "Table Late", "dataAssetId": Uuid::new_v4(), "table": "public.refunds",
                  "lateBySeconds": 7200 },
                { "kind": "Something Else", "dataAssetId": table, "table": "x" },
            ],
        }));
        let item = pipeline_item(&stopped, None, now);
        assert_eq!(
            item.as_ref().map(|item| item.kind),
            Some(AttentionKind::PipelineStopped)
        );
        assert_eq!(
            item.and_then(|item| item.message).as_deref(),
            Some("The check orders_not_null is failing on public.orders (Shop). 1 more reason.")
        );
        // A table its reader may not read is never named.
        let none_readable = pipeline_item(&stopped, Some(&HashSet::new()), now);
        assert_eq!(none_readable.and_then(|item| item.message), None);

        let failed = pipeline(json!({
            "lastRunState": "FAIL", "lastRunStartedAt": "2026-12-17T11:00:00Z",
            "lastErrorMessage": "relation does not exist",
        }));
        let item = pipeline_item(&failed, None, now);
        assert_eq!(
            item.as_ref().map(|item| item.kind),
            Some(AttentionKind::PipelineFailed)
        );
        assert_eq!(
            item.and_then(|item| item.since),
            Some(at("2026-12-17T11:00:00Z"))
        );

        let late = pipeline(json!({
            "lastRunState": "COMPLETE", "lastRunStartedAt": "2026-12-17T08:00:00Z",
            "expectedRunIntervalInSeconds": 3600,
        }));
        let item = pipeline_item(&late, None, now);
        // An hour and its quarter after 08:00.
        assert_eq!(
            item.as_ref().map(|item| item.since),
            Some(Some(at("2026-12-17T09:15:00Z")))
        );
        assert_eq!(item.map(|item| item.overdue_by_seconds), Some(9_900));

        let on_time = pipeline(json!({
            "lastRunState": "COMPLETE", "lastRunStartedAt": "2026-12-17T11:30:00Z",
            "expectedRunIntervalInSeconds": 3600,
        }));
        assert_eq!(pipeline_item(&on_time, None, now), None);
        let retired = pipeline(json!({
            "lastRunState": "FAIL", "lastRunStartedAt": "2026-10-01T11:00:00Z",
        }));
        assert_eq!(pipeline_item(&retired, None, now), None);
    }

    #[test]
    fn a_table_is_late_past_twice_its_interval() {
        let now = at(NOW);
        let changed = Some(at("2026-12-17T09:00:00Z"));
        assert_eq!(
            late_by_seconds(Some("Table"), changed, Some(3_600), now),
            Some(3_600)
        );
        assert_eq!(
            late_by_seconds(Some("View"), changed, Some(3_600), now),
            None
        );
        assert_eq!(
            late_by_seconds(Some("Table"), changed, Some(7_200), now),
            None
        );
        assert_eq!(late_by_seconds(Some("Table"), changed, None, now), None);
        // A table that changes every minute has a quarter of an hour.
        let just = Some(at("2026-12-17T11:50:00Z"));
        assert_eq!(late_by_seconds(Some("Table"), just, Some(60), now), None);
    }

    #[test]
    fn items_are_worst_first() {
        let of = |kind, name: &str, overdue, since: Option<&str>| AttentionItem {
            overdue_by_seconds: overdue,
            since: since.map(at),
            ..AttentionItem::new(kind, name)
        };
        let mut items = vec![
            of(AttentionKind::TableLate, "a", 10, None),
            of(AttentionKind::TableLate, "b", 20, None),
            of(
                AttentionKind::CheckFailing,
                "d",
                0,
                Some("2026-12-17T11:00:00Z"),
            ),
            of(
                AttentionKind::CheckFailing,
                "c",
                0,
                Some("2026-12-17T10:00:00Z"),
            ),
            of(AttentionKind::CheckFailing, "b", 0, None),
            of(AttentionKind::CheckFailing, "a", 0, None),
            of(AttentionKind::CollectionFailed, "z", 0, None),
        ];
        sort_attention_items(&mut items);
        let names: Vec<&str> = items.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, vec!["z", "c", "d", "a", "b", "b", "a"]);
    }
}
