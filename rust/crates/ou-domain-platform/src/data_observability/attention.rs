//! What needs someone in Data Observability now, worst first (Node's
//! `DataObservabilityAttentionReader.ts` and `DataObservabilityAttention.ts`, at `9d77202ce4e`):
//! what the Overview lists, the Issues page pages through and the checks' Status says.
//!
//! Six kinds of thing need someone: a database whose collection failed, a table gone late, a
//! pipeline that failed, was stopped by its circuit breaker or is late, a check failing or unable
//! to run, a data product past its promise and a reconciliation that drifted or could not run.
//! Each names the open alert about it, when its reader may see that alert: someone has been told.
//!
//! Which records these are is decided in one place, for the pages, for Home and for the numbers
//! beside the menu entries ([`needs_someone`]).

pub mod needs_someone;

use crate::data_observability::issue_dismissals::{Dismissal, IssueId};
use crate::data_observability::read_scope::{any_of, db, iso, query, row, table, ReadScope};
use crate::data_observability::stores::compare_names;
use crate::security_event_alerting::{unresolved_state_ids, SecurityRecordKind};
use chrono::{DateTime, Utc};
use ou_db_pg::data_check_health::{
    data_check_health, DataCheckHealth, DataCheckHealthFacts, DBT_TEST_CHECK_TYPE,
};
use ou_db_pg::record_privacy::{service_narrowing, ServiceRequest};
use ou_db_pg::{DbError, FindBy, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// How many named records are read at once: page follows page until all are read.
const RECORDS_PER_PAGE: usize = 1_000;
/// How many open alerts are read at once: read follows read until each monitor has its first.
const ALERTS_PER_READ: u32 = 2_000;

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
    /// The database of the check it is about, which Issues' database filter goes by.
    pub store_of_check: Option<Uuid>,
    /// The monitor that check alerts through.
    pub monitor_id: Option<Uuid>,
    /// How often the late table it is about usually changes.
    pub update_interval_in_seconds: Option<i64>,
}

impl AttentionItem {
    pub(super) fn new(kind: AttentionKind, name: &str) -> Self {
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
            store_of_check: None,
            monitor_id: None,
            update_interval_in_seconds: None,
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
pub fn worst_first(a: &AttentionItem, b: &AttentionItem) -> Ordering {
    let since_or_never = |item: &AttentionItem| {
        let since = item.since.map(|since| since.timestamp_millis());
        since.unwrap_or(i64::MAX)
    };
    a.kind
        .cmp(&b.kind)
        .then_with(|| b.overdue_by_seconds.cmp(&a.overdue_by_seconds))
        .then_with(|| since_or_never(a).cmp(&since_or_never(b)))
        .then_with(|| compare_names(&a.name, &b.name))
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
pub(crate) async fn find_named(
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
pub(crate) async fn count(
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

/// The states of an alert that is open.
pub(crate) async fn open_alert_states(
    service: &PgService,
    project_id: Uuid,
) -> Result<Vec<Uuid>, DbError> {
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

/// The oldest open alert of each of these monitors that the reader may see: what was told of
/// first.
async fn open_alerts_by_monitor(
    service: &PgService,
    project_id: Uuid,
    mut asked: HashSet<Uuid>,
    reader: &InteractionProps,
) -> Result<HashMap<Uuid, AttentionAlert>, DbError> {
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

/// The monitors these checks alert through.
fn monitors_of(checks: &[PgRow]) -> HashSet<Uuid> {
    let monitors = checks.iter().map(|check| row::id(check, "monitorId"));
    monitors.flatten().collect()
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
    let open = open_alerts_by_monitor(service, project_id, monitors_of(checks), reader).await?;
    Ok(health_given(checks, &open))
}

/// [`open_alerts_by_monitor`], as far as they could be read: none when none could.
async fn known_alerts_by_monitor(
    service: &PgService,
    project_id: Uuid,
    monitors: HashSet<Uuid>,
    reader: &InteractionProps,
) -> HashMap<Uuid, AttentionAlert> {
    let read = open_alerts_by_monitor(service, project_id, monitors, reader).await;
    read.unwrap_or_else(|error| {
        tracing::error!("Data Observability: could not read the open alerts of checks: {error}");
        HashMap::new()
    })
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
    let open = known_alerts_by_monitor(
        service,
        scope.project_id,
        monitors_of(&checks),
        scope.reader(),
    )
    .await;
    Ok(health_given(&checks, &open)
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

/// The oldest open alert about each of `subjects` that the reader may see: what was told of first.
async fn open_alerts_by_subject(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    subjects: &HashSet<Subject>,
) -> HashMap<Subject, AttentionAlert> {
    if subjects.is_empty() {
        return HashMap::new();
    }
    let rows = match open_alerts_about(service, pool, scope.project_id, subjects).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!("Data Observability: could not read data alerts: {error}");
            return HashMap::new();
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
    let mut by_subject = HashMap::new();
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
            by_subject.entry(subject).or_insert_with(|| alert.clone());
        }
    }
    by_subject
}

/// Adds the open alert about each item, only one the reader may see (`addOpenAlerts`): of a check
/// its monitor's, of a table, a pipeline and a database the one the data alerts record it by.
async fn add_open_alerts(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    items: &mut [AttentionItem],
) {
    let monitors: HashSet<Uuid> = items.iter().filter_map(|item| item.monitor_id).collect();
    let subjects: HashSet<Subject> = items.iter().filter_map(subject_of).collect();
    let (by_monitor, by_subject) = tokio::join!(
        known_alerts_by_monitor(service, scope.project_id, monitors, scope.reader()),
        open_alerts_by_subject(service, pool, scope, &subjects),
    );
    for item in items {
        let alert = match item.monitor_id {
            Some(monitor) => by_monitor.get(&monitor),
            None => subject_of(item).and_then(|subject| by_subject.get(&subject)),
        };
        item.alert = alert.cloned();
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

    #[test]
    fn items_are_worst_first() {
        let of = |kind, name: &str, overdue, since: Option<&str>| AttentionItem {
            overdue_by_seconds: overdue,
            since: since.map(at),
            ..AttentionItem::new(kind, name)
        };
        let mut items = [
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
        items.sort_by(worst_first);
        let names: Vec<&str> = items.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, vec!["z", "c", "d", "a", "b", "b", "a"]);
    }
}
