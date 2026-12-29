//! The data issues people dismissed.
//!
//! An issue is no record of its own: it is how a database, a table, a pipeline, a check, a data
//! product or a reconciliation stands now ([`attention`]). Dismissing one writes down its kind and
//! the record it is about (a `RecommendationDismissal`), which hides it for everyone in the project
//! while the same problem goes on. Each kind has a time that moves when its problem ends or a new
//! one begins, and a dismissal made before that time is over: the next problem is told of without
//! anybody having to restore anything.
//!
//! Three reads say what needs someone - the product's pages, the header's count and Home's list -
//! and all three ask here what to leave out.
//!
//! [`attention`]: crate::data_observability::attention

use crate::data_observability::attention::{AttentionItem, AttentionKind};
use crate::data_observability::overview::read_state;
use crate::data_observability::read_scope::{
    any_of, db, iso, query, table, DatabaseUse, ReadScope,
};
use crate::security_data::DATA_OBSERVABILITY_OPERATE;
use chrono::{DateTime, Utc};
use futures::{StreamExt, TryStreamExt};
use ou_db_pg::{CreateBy, DbError, DeleteBy, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use uuid::Uuid;

/// What a dismissed issue is written down under (`RecommendationType.DataIssue`).
const DATA_ISSUE: &str = "DataIssue";
/// The most issues one request names: a page of them (`MAX_DATA_OBSERVABILITY_ISSUES_PAGE`).
const MAX_ISSUES_NAMED: usize = 1_000;
/// How many dismissals are written at once.
const WRITES_AT_ONCE: usize = 8;

/// An issue, by its kind and the record it is about: `<kind>:<id>` on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IssueId {
    /// Its kind.
    pub kind: AttentionKind,
    /// The database, table, pipeline, check, data product or reconciliation it is about.
    pub record: Uuid,
}

impl fmt::Display for IssueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.kind.as_str(), self.record)
    }
}

impl IssueId {
    fn parse(id: &str) -> Option<Self> {
        let (kind, record) = id.split_once(':')?;
        Some(Self {
            kind: AttentionKind::ALL
                .into_iter()
                .find(|one| one.as_str() == kind)?,
            record: Uuid::parse_str(record).ok()?,
        })
    }
}

/// The kinds that are one problem of a record. A check that fails and one that cannot run are two
/// ways it stands, never both at once, and going from one to the other ends a dismissal.
const fn one_problem(kind: AttentionKind) -> &'static [AttentionKind] {
    use AttentionKind as Kind;
    match kind {
        Kind::CheckFailing | Kind::CheckCouldNotRun => {
            &[Kind::CheckFailing, Kind::CheckCouldNotRun]
        }
        Kind::ReconciliationDrifted | Kind::ReconciliationCouldNotRun => {
            &[Kind::ReconciliationDrifted, Kind::ReconciliationCouldNotRun]
        }
        Kind::CollectionFailed => &[Kind::CollectionFailed],
        Kind::PipelineFailed => &[Kind::PipelineFailed],
        Kind::PipelineStopped => &[Kind::PipelineStopped],
        Kind::PipelineLate => &[Kind::PipelineLate],
        Kind::DataProductLate => &[Kind::DataProductLate],
        Kind::TableLate => &[Kind::TableLate],
    }
}

/// The table that holds what an issue of this kind is about.
const fn table_of(kind: AttentionKind) -> &'static str {
    use AttentionKind as Kind;
    match kind {
        Kind::CollectionFailed => "DataStore",
        Kind::TableLate => "DataAsset",
        Kind::PipelineFailed | Kind::PipelineStopped | Kind::PipelineLate => "DataPipeline",
        Kind::CheckFailing | Kind::CheckCouldNotRun => "DataCheck",
        Kind::DataProductLate => "DataProduct",
        Kind::ReconciliationDrifted | Kind::ReconciliationCouldNotRun => "DataReconciliation",
    }
}

/// That somebody dismissed an issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dismissal {
    at: DateTime<Utc>,
    /// Their name, or their email without one; none once their account is gone.
    by: Option<String>,
}

impl Dismissal {
    /// The dismissal, as the pages read it.
    pub fn to_json(&self) -> Value {
        json!({ "at": iso(self.at), "by": self.by })
    }
}

/// The dismissals of a project that hold now, by the issue each hides.
#[derive(Debug, Clone, Default)]
pub struct Dismissals(HashMap<IssueId, Dismissal>);

impl Dismissals {
    /// Reads them. By kind, a dismissal made before one of these is over: the database was
    /// collected again, the pipeline succeeded, was stopped anew or ran, the table changed, the
    /// data product or reconciliation changed its status, the check its health. A check's private
    /// alert does not change the health that is kept, so a new alert counts as well.
    async fn read(pool: &PgPool, project_id: Uuid) -> Result<Self, DbError> {
        type Row = (String, Uuid, DateTime<Utc>, Option<String>);
        let rows: Vec<Row> = sqlx::query_as(
            r#"SELECT dismissed."recommendationId", dismissed."resourceId", dismissed."createdAt",
                      COALESCE(NULLIF(person."name", ''), person."email")
               FROM "RecommendationDismissal" dismissed
               LEFT JOIN "User" person
                 ON person."_id" = dismissed."createdByUserId" AND person."deletedAt" IS NULL
               LEFT JOIN "DataStore" store
                 ON dismissed."resourceType" = 'DataStore' AND store."_id" = dismissed."resourceId"
               LEFT JOIN "DataAsset" asset
                 ON dismissed."resourceType" = 'DataAsset' AND asset."_id" = dismissed."resourceId"
               LEFT JOIN "DataPipeline" pipeline
                 ON dismissed."resourceType" = 'DataPipeline'
                    AND pipeline."_id" = dismissed."resourceId"
               LEFT JOIN "DataCheck" checked
                 ON dismissed."resourceType" = 'DataCheck' AND checked."_id" = dismissed."resourceId"
               LEFT JOIN "DataProduct" product
                 ON dismissed."resourceType" = 'DataProduct' AND product."_id" = dismissed."resourceId"
               LEFT JOIN "DataReconciliation" reconciliation
                 ON dismissed."resourceType" = 'DataReconciliation'
                    AND reconciliation."_id" = dismissed."resourceId"
               WHERE dismissed."projectId" = $1 AND dismissed."deletedAt" IS NULL
                 AND dismissed."recommendationType" = $2
                 AND COALESCE(store."_id", asset."_id", pipeline."_id", checked."_id", product."_id",
                              reconciliation."_id") IS NOT NULL
                 AND dismissed."createdAt" >= COALESCE(
                       CASE dismissed."recommendationId"
                         WHEN 'Collection Failed' THEN store."tableHealthCollectedAt"
                         WHEN 'Table Late' THEN asset."lastChangedAt"
                         WHEN 'Pipeline Failed' THEN pipeline."lastSuccessAt"
                         WHEN 'Pipeline Stopped' THEN pipeline."circuitBreakerStoppedAt"
                         WHEN 'Pipeline Late' THEN pipeline."lastRunStartedAt"
                         WHEN 'Data Product Late' THEN product."statusChangedAt"
                         ELSE COALESCE(
                           reconciliation."statusChangedAt",
                           GREATEST(checked."healthChangedAt",
                                    (SELECT MAX(told."createdAt") FROM "Alert" told
                                     WHERE told."monitorId" = checked."monitorId"
                                       AND told."deletedAt" IS NULL)))
                       END,
                       '-infinity')
               ORDER BY dismissed."createdAt""#,
        )
        .bind(project_id)
        .bind(DATA_ISSUE)
        .fetch_all(pool)
        .await
        .map_err(db)?;
        let mut held = HashMap::new();
        for (kind, record, at, by) in rows {
            let Some(kind) = AttentionKind::ALL.into_iter().find(|k| k.as_str() == kind) else {
                continue;
            };
            for kind in one_problem(kind) {
                let of = IssueId {
                    kind: *kind,
                    record,
                };
                held.insert(of, Dismissal { at, by: by.clone() });
            }
        }
        Ok(Self(held))
    }

    /// The dismissals that hold, or none when they cannot be read: what needs someone is then told
    /// of, never hidden.
    pub async fn as_far_as_known(pool: &PgPool, project_id: Uuid) -> Self {
        Self::read(pool, project_id).await.unwrap_or_else(|error| {
            tracing::error!("Data Observability: could not read the dismissed issues: {error}");
            Self::default()
        })
    }

    /// The dismissal that hides this issue.
    pub fn of(&self, issue: IssueId) -> Option<&Dismissal> {
        self.0.get(&issue)
    }

    /// The condition of a query that leaves out the records whose issue of this kind is dismissed.
    pub fn left_out(&self, kind: AttentionKind) -> (&'static str, Value) {
        let records: Vec<String> = self
            .0
            .keys()
            .filter(|issue| issue.kind == kind)
            .map(|issue| issue.record.to_string())
            .collect();
        ("_id", json!({ "_type": "IncludesNone", "value": records }))
    }
}

/// What a request did to an issue it named, in the words its answer uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// It is dismissed now, or restored.
    Changed,
    /// It was so already.
    Unchanged,
    /// It is no issue any more.
    Over,
    /// The caller's role does not reach what it is about.
    NotPermitted,
}

impl Outcome {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Changed => "Changed",
            Self::Unchanged => "Unchanged",
            Self::Over => "Over",
            Self::NotPermitted => "Not Permitted",
        }
    }
}

/// The issues a request names (`issueIds`).
pub fn issues_named(body: &Value) -> Result<Vec<IssueId>, DbError> {
    let refuse = |why: &str| DbError::BadData(why.to_string());
    let named = body.get("issueIds").and_then(Value::as_array);
    let mut issues = named
        .into_iter()
        .flatten()
        .map(|id| id.as_str().and_then(IssueId::parse))
        .collect::<Option<Vec<IssueId>>>()
        .filter(|issues| !issues.is_empty())
        .ok_or_else(|| refuse("Name the issues: issueIds."))?;
    if issues.len() > MAX_ISSUES_NAMED {
        return Err(refuse("Name at most 1000 issues at a time."));
    }
    issues.sort_unstable();
    issues.dedup();
    Ok(issues)
}

/// Hides these issues for everyone in the project, each while the same problem goes on. Only one
/// the caller sees is dismissed: a problem that is over, or never was, would hide the next one.
pub async fn dismiss(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    issues: &[IssueId],
    now: DateTime<Utc>,
) -> Result<Value, DbError> {
    let attention = read_state(service, pool, scope, now).await?.attention;
    let (open, mut outcomes) = to_change(
        service,
        scope,
        issues,
        &attention.items,
        &attention.dismissed,
    )
    .await?;
    let dismissals = table("RecommendationDismissal")?;
    // One that is over would refuse the new one its place.
    for (kind, records) in by_kind(&open) {
        let over = DeleteBy::new(
            written(scope.project_id, kind, any_of(records)),
            InteractionProps::root(),
        );
        service.hard_delete_by(dismissals, over).await?;
    }
    let as_the_caller = scope.reader().on_behalf_of();
    let dismissed: Vec<(IssueId, Outcome)> = futures::stream::iter(open)
        .map(|issue| {
            let record = json!(issue.record.to_string());
            let mut dismissal = written(scope.project_id, issue.kind, record);
            dismissal.insert("resourceType".to_string(), json!(table_of(issue.kind)));
            let create = CreateBy::new(dismissal, as_the_caller.clone());
            async move {
                match service.create_with(dismissals, create).await {
                    Ok(_) => Ok((issue, Outcome::Changed)),
                    // Somebody else dismissed it at the same moment.
                    Err(DbError::ValueTaken { .. }) => Ok((issue, Outcome::Unchanged)),
                    Err(error) => Err(error),
                }
            }
        })
        .buffer_unordered(WRITES_AT_ONCE)
        .try_collect()
        .await?;
    outcomes.extend(dismissed);
    Ok(answer(&outcomes))
}

/// Shows these issues again.
pub async fn restore(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    issues: &[IssueId],
    now: DateTime<Utc>,
) -> Result<Value, DbError> {
    let attention = read_state(service, pool, scope, now).await?.attention;
    let (dismissed, mut outcomes) = to_change(
        service,
        scope,
        issues,
        &attention.dismissed,
        &attention.items,
    )
    .await?;
    let as_the_caller = scope.reader().on_behalf_of();
    for (kind, records) in by_kind(&dismissed) {
        for kind in one_problem(kind) {
            let written = written(scope.project_id, *kind, any_of(records.iter().copied()));
            let restored = DeleteBy::new(written, as_the_caller.clone());
            service
                .delete_by(table("RecommendationDismissal")?, restored)
                .await?;
        }
    }
    outcomes.extend(dismissed.into_iter().map(|issue| (issue, Outcome::Changed)));
    Ok(answer(&outcomes))
}

/// What became of each issue a request named.
type Outcomes = BTreeMap<IssueId, Outcome>;

/// Of the issues `named`, the ones the request changes - `changeable`, as far as the caller's role
/// reaches - and what became of the others, of which `as_asked` are so already.
async fn to_change(
    service: &PgService,
    scope: &ReadScope<'_>,
    named: &[IssueId],
    changeable: &[AttentionItem],
    as_asked: &[AttentionItem],
) -> Result<(Vec<IssueId>, Outcomes), DbError> {
    let ids = |items: &[AttentionItem]| -> HashSet<IssueId> {
        items.iter().filter_map(AttentionItem::issue).collect()
    };
    let (changeable, as_asked) = (ids(changeable), ids(as_asked));
    let to_change: Vec<IssueId> = named
        .iter()
        .copied()
        .filter(|issue| changeable.contains(issue))
        .collect();
    let reached = reached(service, scope, &to_change).await?;
    let outcomes = named
        .iter()
        .filter(|issue| !reached.contains(issue))
        .map(|issue| {
            let outcome = if changeable.contains(issue) {
                Outcome::NotPermitted
            } else if as_asked.contains(issue) {
                Outcome::Unchanged
            } else {
                Outcome::Over
            };
            (*issue, outcome)
        })
        .collect();
    Ok((reached.into_iter().collect(), outcomes))
}

/// The answer to a request: what became of each issue, by its id.
fn answer(outcomes: &Outcomes) -> Value {
    let outcomes: Map<String, Value> = outcomes
        .iter()
        .map(|(issue, outcome)| (issue.to_string(), json!(outcome.as_str())))
        .collect();
    json!({ "outcomes": outcomes })
}

/// The records of these issues, by kind.
fn by_kind(issues: &[IssueId]) -> BTreeMap<AttentionKind, Vec<Uuid>> {
    let mut by_kind: BTreeMap<AttentionKind, Vec<Uuid>> = BTreeMap::new();
    for issue in issues {
        by_kind.entry(issue.kind).or_default().push(issue.record);
    }
    by_kind
}

/// What says which issue a dismissal is of: its columns, or the condition that finds it.
fn written(project_id: Uuid, kind: AttentionKind, record: Value) -> Map<String, Value> {
    query([
        ("projectId", json!(project_id.to_string())),
        ("recommendationType", json!(DATA_ISSUE)),
        ("recommendationId", json!(kind.as_str())),
        ("resourceId", record),
    ])
}

/// Of these issues, the ones about a record that the caller's grants to act in Data Observability
/// reach: a role limited to some labels may read more than it changes.
async fn reached(
    service: &PgService,
    scope: &ReadScope<'_>,
    issues: &[IssueId],
) -> Result<HashSet<IssueId>, DbError> {
    let mut reached = HashSet::new();
    for (kind, records) in by_kind(issues) {
        let records = if kind == AttentionKind::CollectionFailed {
            let databases = scope.databases(service);
            let mut reached = Vec::new();
            for database in records {
                if databases.reaches(database, DatabaseUse::Operate).await? {
                    reached.push(database);
                }
            }
            reached
        } else {
            service
                .ids_reached_by(
                    table(table_of(kind))?,
                    &records,
                    scope.reader(),
                    DATA_OBSERVABILITY_OPERATE,
                )
                .await?
        };
        reached.extend(records.into_iter().map(|record| IssueId { kind, record }));
    }
    Ok(reached)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_issue_is_named_by_its_kind_and_its_record() {
        let record = Uuid::from_u128(7);
        for kind in AttentionKind::ALL {
            let issue = IssueId { kind, record };
            assert_eq!(IssueId::parse(&issue.to_string()), Some(issue));
            // What a dismissal of one kind of a problem hides, one of the other hides too.
            for other in one_problem(kind) {
                assert!(one_problem(*other).contains(&kind));
                assert_eq!(table_of(*other), table_of(kind));
            }
        }
        for not_one in ["", "Table Late", "Table Late:orders", "Something New:"] {
            assert_eq!(IssueId::parse(not_one), None, "{not_one}");
        }
    }

    #[test]
    fn a_request_names_the_issues_it_is_about() {
        let table = format!("Table Late:{}", Uuid::from_u128(1));
        let named = |ids: Value| issues_named(&json!({ "issueIds": ids }));
        assert_eq!(
            named(json!([table, table])).ok(),
            Some(vec![IssueId {
                kind: AttentionKind::TableLate,
                record: Uuid::from_u128(1)
            }])
        );
        let refusal = |ids: Value| named(ids).err().map(|error| error.to_string());
        for ids in [
            json!([]),
            json!(table),
            json!(null),
            json!([table, "orders"]),
        ] {
            assert_eq!(
                refusal(ids.clone()).as_deref(),
                Some("Name the issues: issueIds."),
                "{ids}"
            );
        }
        let too_many: Vec<String> = (0..=1_000)
            .map(|n| format!("Table Late:{}", Uuid::from_u128(n)))
            .collect();
        assert_eq!(
            refusal(json!(too_many)).as_deref(),
            Some("Name at most 1000 issues at a time.")
        );
    }
}
