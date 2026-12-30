//! The one place that decides what needs someone in Data Observability. The Overview and the Issues
//! page read all of it, Home the worst of it, and the numbers beside the menu entries count it.
//!
//! Each kind of problem is a condition on what its record keeps ([`problems`]) - when a table or a
//! pipeline goes late, how a check stands - so that a number, which every page asks for, costs a
//! few counts, however many tables, checks and alerts a project has. What no record keeps is asked
//! beside it: which collections failed ([`failed_stores`]), what people dismissed ([`Dismissals`]),
//! and which checks fail for this reader alone, by a private alert that they may see.

use super::{
    add_open_alerts, columns, count, find, find_named, open_alerts_by_monitor, rows_or_nothing,
    worst_first, AttentionItem, AttentionKind,
};
use crate::data_observability::circuit_breaker::{
    describe_stop, read_stop_reasons, readable_tables_named, StopReason,
};
use crate::data_observability::issue_dismissals::{table_of, Dismissals, IssueId};
use crate::data_observability::pipeline_schedule::MAX_LATENESS_WATCH_IN_SECONDS;
use crate::data_observability::read_scope::{any_of, db, iso, query, row, ReadScope};
use crate::data_observability::stores::{failed_stores, FailedStore};
use chrono::{DateTime, Duration, Utc};
use futures::future::{join_all, try_join_all};
use ou_db_pg::data_check_health::{monitors_with_open_private_alerts, DataCheckHealth};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most records of one kind that the pages read.
const MAX_READ: u32 = 50_000;
/// The most that are read to find the worst few among them.
const MAX_READ_FOR_THE_WORST: u32 = 5_000;

/// When a thing was due by if it is late `now`: a whole second ago.
pub(crate) fn late_if_due_by(now: DateTime<Utc>) -> DateTime<Utc> {
    now - Duration::seconds(1)
}

/// The condition of the tables that are late.
pub(crate) fn late_tables(now: DateTime<Utc>) -> Map<String, Value> {
    query([
        ("isDropped", json!(false)),
        ("lateAt", compared("LessThanOrEqual", late_if_due_by(now))),
    ])
}

fn compared(how: &str, at: DateTime<Utc>) -> Value {
    json!({ "_type": how, "value": iso(at) })
}

/// A kind of problem, and which records have it.
#[derive(Debug)]
struct Problem {
    /// The kind: the worse of the two that a check, or a reconciliation, can have.
    kind: AttentionKind,
    /// The condition its records meet, in [`table_of`] its kind.
    conditions: Map<String, Value>,
    /// The column that says since when: the longest so are read first.
    since: &'static str,
}

/// Every kind of problem but a failed collection. A pipeline is told of once: a stop by its circuit
/// breaker explains a run that failed or did not start, and one not seen for a month is retired. A
/// reconciliation's two checks are told of as the reconciliation. A check stands as it keeps it, or
/// fails by one of the monitors `failing_for_reader`.
fn problems(
    project_id: Uuid,
    failing_for_reader: &HashSet<Uuid>,
    now: DateTime<Utc>,
) -> Vec<Problem> {
    let among = |values: &[&str]| json!({ "_type": "Includes", "value": values });
    let not_among = |values: &[&str]| json!({ "_type": "IncludesNoneOrNull", "value": values });
    let unset = || json!({ "_type": "IsNull" });
    let retired = now - Duration::seconds(MAX_LATENESS_WATCH_IN_SECONDS);
    let run_failed = ["FAIL", "ABORT"];
    let [failing, could_not_run, off] = [
        DataCheckHealth::Failing,
        DataCheckHealth::CouldNotRun,
        DataCheckHealth::Off,
    ]
    .map(DataCheckHealth::as_str);

    let mut problems = vec![
        (AttentionKind::TableLate, late_tables(now), "lateAt"),
        (
            AttentionKind::PipelineStopped,
            query([(
                "circuitBreakerStoppedAt",
                compared("GreaterThanOrEqual", retired),
            )]),
            "circuitBreakerStoppedAt",
        ),
        (
            AttentionKind::PipelineFailed,
            query([
                ("circuitBreakerStoppedAt", unset()),
                ("lastRunState", among(&run_failed)),
                // There is no "or equal" with "or null".
                (
                    "lastRunStartedAt",
                    compared("GreaterThanOrNull", retired - Duration::milliseconds(1)),
                ),
            ]),
            "lastFailureAt",
        ),
        (
            AttentionKind::PipelineLate,
            query([
                ("circuitBreakerStoppedAt", unset()),
                ("lastRunState", not_among(&run_failed)),
                ("lastRunStartedAt", compared("GreaterThanOrEqual", retired)),
                ("lateAt", compared("LessThanOrEqual", late_if_due_by(now))),
            ]),
            "lateAt",
        ),
        (
            AttentionKind::CheckFailing,
            query([
                ("dataReconciliationId", unset()),
                ("health", among(&[failing, could_not_run])),
            ]),
            "lastRunAt",
        ),
        (
            AttentionKind::DataProductLate,
            query([("status", json!("Late"))]),
            "statusChangedAt",
        ),
        (
            AttentionKind::ReconciliationDrifted,
            query([("status", among(&["Drifted", "Failed"]))]),
            "statusChangedAt",
        ),
    ];
    if !failing_for_reader.is_empty() {
        problems.push((
            AttentionKind::CheckFailing,
            query([
                ("dataReconciliationId", unset()),
                ("monitorId", any_of(failing_for_reader.iter().copied())),
                ("health", not_among(&[failing, could_not_run, off])),
            ]),
            "lastRunAt",
        ));
    }
    problems
        .into_iter()
        .map(|(kind, mut conditions, since)| {
            conditions.insert("projectId".to_string(), json!(project_id.to_string()));
            Problem {
                kind,
                conditions,
                since,
            }
        })
        .collect()
}

/// What needs someone now, of what its reader may read.
#[derive(Debug)]
pub struct NeedsSomeone<'a> {
    service: &'a PgService,
    pool: &'a PgPool,
    scope: &'a ReadScope<'a>,
    now: DateTime<Utc>,
    problems: Vec<Problem>,
    failed_stores: Vec<FailedStore>,
    failing_for_reader: HashSet<Uuid>,
    dismissals: Dismissals,
}

/// What needs someone, worst first.
#[derive(Debug, Clone, Default)]
pub struct Attention {
    /// What nobody dismissed.
    pub items: Vec<AttentionItem>,
    /// What somebody did.
    pub dismissed: Vec<AttentionItem>,
}

impl Attention {
    /// The items of a kind, dismissed or not.
    pub fn of(&self, kind: AttentionKind) -> impl Iterator<Item = &AttentionItem> {
        let all = self.items.iter().chain(&self.dismissed);
        all.filter(move |item| item.kind == kind)
    }
}

impl<'a> NeedsSomeone<'a> {
    /// What needs someone, as `scope` may read it.
    pub async fn of(
        service: &'a PgService,
        pool: &'a PgPool,
        scope: &'a ReadScope<'a>,
        now: DateTime<Utc>,
    ) -> Result<Self, DbError> {
        let (dismissals, failed_stores, failing_for_reader) = tokio::join!(
            Dismissals::as_far_as_known(pool, scope.project_id),
            failed_stores(service, pool, scope),
            failing_for_reader(service, pool, scope),
        );
        Ok(Self {
            service,
            pool,
            scope,
            now,
            problems: problems(scope.project_id, &failing_for_reader, now),
            failed_stores: failed_stores?,
            failing_for_reader,
            dismissals,
        })
    }

    /// How many things need someone, but for those somebody dismissed.
    pub async fn count(&self) -> Result<u64, DbError> {
        let counted = self.problems.iter().map(|problem| {
            count(
                self.service,
                table_of(problem.kind),
                self.not_dismissed(problem),
                self.props_of(problem.kind),
            )
        });
        let counted: u64 = try_join_all(counted).await?.into_iter().sum();
        let failed_stores = self.failed_stores.iter().filter(|store| {
            let issue = IssueId {
                kind: AttentionKind::CollectionFailed,
                record: store.id,
            };
            self.dismissals.of(issue).is_none()
        });
        Ok(counted + failed_stores.count() as u64)
    }

    /// The worst `how_many` of what nobody dismissed.
    pub async fn worst(&self, how_many: usize) -> Result<Vec<AttentionItem>, DbError> {
        let mut items = self.read(MAX_READ_FOR_THE_WORST, false).await?;
        items.truncate(how_many);
        self.explain(&mut items).await;
        Ok(items)
    }

    /// Every kind's items, worst first, of `limit` records each at most.
    async fn read(&self, limit: u32, with_dismissed: bool) -> Result<Vec<AttentionItem>, DbError> {
        let read = join_all(self.problems.iter().map(|problem| async move {
            let conditions = if with_dismissed {
                problem.conditions.clone()
            } else {
                self.not_dismissed(problem)
            };
            find(
                self.service,
                table_of(problem.kind),
                conditions,
                &shown(problem.kind),
                Some((problem.since, "ASC")),
                limit,
                self.props_of(problem.kind),
            )
            .await
        }))
        .await;
        let mut items: Vec<AttentionItem> =
            self.failed_stores.iter().map(failed_collection).collect();
        for (problem, rows) in self.problems.iter().zip(read) {
            let rows = if problem.kind == AttentionKind::TableLate {
                // The Overview says how many are late, too: never that none is.
                rows?
            } else {
                rows_or_nothing(table_of(problem.kind), rows)
            };
            items.extend(rows.iter().map(|row| self.item(problem.kind, row)));
        }
        for item in &mut items {
            let issue = item.issue();
            item.dismissal = issue.and_then(|issue| self.dismissals.of(issue)).cloned();
        }
        items.retain(|item| with_dismissed || item.dismissal.is_none());
        items.sort_by(worst_first);
        Ok(items)
    }

    /// The condition of the records with a problem that nobody dismissed.
    fn not_dismissed(&self, problem: &Problem) -> Map<String, Value> {
        let mut conditions = problem.conditions.clone();
        let (column, left_out) = self.dismissals.left_out(problem.kind);
        conditions.insert(column.to_string(), left_out);
        conditions
    }

    /// What the records of a kind are read with.
    fn props_of(&self, kind: AttentionKind) -> &InteractionProps {
        match table_of(kind) {
            "DataAsset" => self.scope.table_props(),
            "DataPipeline" => self.scope.pipeline_props(),
            "DataCheck" => self.scope.check_props(),
            _ => self.scope.shared_props(),
        }
    }

    /// What is told of a record with a problem of this kind.
    fn item(&self, kind: AttentionKind, record: &PgRow) -> AttentionItem {
        let id = row::id(record, "_id");
        let text = |column: &str| row::text(record, column).map(str::to_string);
        let at = |column: &str| row::time(record, column);
        let name = |column: &str| row::text(record, column).unwrap_or_default();
        let late_for = at("lateAt").map_or(0, |late_at| (self.now - late_at).num_seconds());
        match table_of(kind) {
            "DataAsset" => AttentionItem {
                place: text("dataStoreName"),
                overdue_by_seconds: late_for,
                since: at("lastChangedAt"),
                data_asset_id: id,
                data_store_id: row::id(record, "dataStoreId"),
                update_interval_in_seconds: row::int(record, "updateIntervalInSeconds"),
                ..AttentionItem::new(kind, name("assetKey"))
            },
            "DataPipeline" => {
                let job = row::text(record, "jobName");
                let namespace = row::text(record, "jobNamespace");
                let of_it = AttentionItem {
                    place: job.and(namespace).map(str::to_string),
                    data_pipeline_id: id,
                    ..AttentionItem::new(kind, job.or(namespace).unwrap_or_default())
                };
                match kind {
                    AttentionKind::PipelineStopped => AttentionItem {
                        since: at("circuitBreakerStoppedAt"),
                        ..of_it
                    },
                    AttentionKind::PipelineLate => AttentionItem {
                        overdue_by_seconds: late_for,
                        since: at("lateAt"),
                        ..of_it
                    },
                    _ => AttentionItem {
                        message: text("lastErrorMessage"),
                        since: at("lastFailureAt")
                            .or_else(|| at("lastRunEndedAt"))
                            .or_else(|| at("lastRunStartedAt")),
                        ..of_it
                    },
                }
            }
            "DataCheck" => {
                let monitor_id = row::id(record, "monitorId");
                let fails = name("health") == DataCheckHealth::Failing.as_str()
                    || monitor_id.is_some_and(|id| self.failing_for_reader.contains(&id));
                let kind = if fails {
                    AttentionKind::CheckFailing
                } else {
                    AttentionKind::CheckCouldNotRun
                };
                let table = record.get("dataAsset").and_then(Value::as_object);
                AttentionItem {
                    place: table
                        .and_then(|table| row::text(table, "assetKey"))
                        .map(str::to_string),
                    message: text("lastRunMessage"),
                    since: at("lastRunAt"),
                    data_check_id: id,
                    data_asset_id: row::id(record, "dataAssetId"),
                    store_of_check: row::id(record, "dataStoreId"),
                    monitor_id,
                    ..AttentionItem::new(kind, name("name"))
                }
            }
            "DataProduct" => AttentionItem {
                since: at("statusChangedAt"),
                data_product_id: id,
                ..AttentionItem::new(kind, name("name"))
            },
            _ => {
                let kind = if name("status") == "Drifted" {
                    AttentionKind::ReconciliationDrifted
                } else {
                    AttentionKind::ReconciliationCouldNotRun
                };
                AttentionItem {
                    message: text("statusMessage"),
                    since: at("statusChangedAt"),
                    data_reconciliation_id: id,
                    ..AttentionItem::new(kind, name("name"))
                }
            }
        }
    }

    /// Adds what is asked for by item: why each stopped pipeline was stopped, and the open alert
    /// about each.
    async fn explain(&self, items: &mut [AttentionItem]) {
        let stopped: Vec<Uuid> = items
            .iter()
            .filter(|item| item.kind == AttentionKind::PipelineStopped)
            .filter_map(|item| item.data_pipeline_id)
            .collect();
        let reasons = self.stop_reasons(&stopped).await.unwrap_or_else(|error| {
            tracing::error!(
                "Data Observability: could not read why pipelines were stopped: {error}"
            );
            HashMap::new()
        });
        for item in items.iter_mut() {
            let of_it = item.data_pipeline_id.and_then(|id| reasons.get(&id));
            if let Some(of_it) = of_it {
                item.message = describe_stop(of_it);
            }
        }
        add_open_alerts(self.service, self.pool, self.scope, items).await;
    }

    /// Why each of these pipelines was stopped, by the tables the reader may read. Read as
    /// OneUptime: the reasons name tables, so no role reads that column.
    async fn stop_reasons(
        &self,
        pipelines: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<StopReason>>, DbError> {
        let found = find_named(
            self.service,
            "DataPipeline",
            self.scope.project_id,
            pipelines,
            &columns(&["_id", "circuitBreakerReasons"]),
            &InteractionProps::root(),
        )
        .await?;
        let mut reasons: HashMap<Uuid, Vec<StopReason>> = found
            .iter()
            .filter_map(|pipeline| {
                let reasons = read_stop_reasons(pipeline.get("circuitBreakerReasons"));
                Some((row::id(pipeline, "_id")?, reasons))
            })
            .collect();
        let readable =
            readable_tables_named(self.service, self.scope, reasons.values().flatten()).await?;
        for reasons in reasons.values_mut() {
            reasons.retain(|reason| readable.contains(&reason.data_asset_id));
        }
        Ok(reasons)
    }
}

/// All that needs someone, and all that somebody dismissed: what the pages list.
pub async fn read_attention(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    now: DateTime<Utc>,
) -> Result<Attention, DbError> {
    let needs = NeedsSomeone::of(service, pool, scope, now).await?;
    let mut items = needs.read(MAX_READ, true).await?;
    needs.explain(&mut items).await;
    let (items, dismissed) = items.into_iter().partition(|item| item.dismissal.is_none());
    Ok(Attention { items, dismissed })
}

/// The monitors of checks with an open private alert that this reader may see: to everybody else
/// the check stands as it keeps it.
async fn failing_for_reader(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
) -> HashSet<Uuid> {
    let seen = async {
        let private = monitors_with_open_private_alerts(pool, scope.project_id)
            .await
            .map_err(db)?;
        open_alerts_by_monitor(service, scope.project_id, private, scope.reader()).await
    };
    match seen.await {
        Ok(seen) => seen.into_keys().collect(),
        Err(error) => {
            tracing::error!(
                "Data Observability: could not read the private alerts of checks: {error}"
            );
            HashSet::new()
        }
    }
}

/// What is told of a database whose last collection failed.
fn failed_collection(store: &FailedStore) -> AttentionItem {
    AttentionItem {
        place: Some(store.kind.clone()).filter(|kind| !kind.is_empty()),
        message: store.message.clone(),
        since: store.collected_at,
        data_store_id: Some(store.id),
        ..AttentionItem::new(AttentionKind::CollectionFailed, &store.name)
    }
}

/// What is read of a record with a problem of this kind, to tell of it.
fn shown(kind: AttentionKind) -> Map<String, Value> {
    match table_of(kind) {
        "DataAsset" => columns(&[
            "_id",
            "assetKey",
            "dataStoreId",
            "dataStoreName",
            "lastChangedAt",
            "lateAt",
            "updateIntervalInSeconds",
        ]),
        "DataPipeline" => columns(&[
            "_id",
            "circuitBreakerStoppedAt",
            "jobName",
            "jobNamespace",
            "lastErrorMessage",
            "lastFailureAt",
            "lastRunEndedAt",
            "lastRunStartedAt",
            "lateAt",
        ]),
        "DataCheck" => {
            let mut shown = columns(&[
                "_id",
                "dataAssetId",
                "dataStoreId",
                "health",
                "lastRunAt",
                "lastRunMessage",
                "monitorId",
                "name",
            ]);
            shown.insert("dataAsset".to_string(), json!({ "assetKey": true }));
            shown
        }
        "DataProduct" => columns(&["_id", "name", "statusChangedAt"]),
        _ => columns(&["_id", "name", "status", "statusChangedAt", "statusMessage"]),
    }
}
