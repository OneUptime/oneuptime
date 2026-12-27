//! The alerts cloud budgets and commitments raise and resolve, as Node's evaluators raise
//! them: through the alerts' own service - so the alert's owners are added, its on-call
//! policies are paged and its feed is written by the alert's hooks - and resolved by a state
//! timeline entry of the project's resolved state.
//!
//! What names an alert forgets it once it is over, so the job that resolves it is queued with that
//! write ([`write_and_resolve`]), and comes again until the alert is resolved. The alerts of a
//! budget that is deleted or turned off, which no check of it resolves, are looked for by what they
//! are known by ([`Budgets::resolve_unchecked_alerts`]), and so are those of commitments and
//! accounts that are deleted ([`resolve_alerts_of_deleted`]) and those that a budget that was
//! changed takes back ([`Budgets::decide`]).

use super::decide::{decide, take_back, AlertKind, DecideInput, Decision, TakenBack};
use super::notices::{occurrence, NOTICE_KIND};
use async_trait::async_trait;
use ou_config::automatic_records::AutomaticRecord;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, PgRow, PgService};
use ou_model_hooks::state_order;
use ou_runtime::job_failures::one_failed;
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::queues::QueueName;
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgArguments;
use sqlx::query::Query;
use sqlx::{PgPool, Postgres, Row};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The job that resolves an alert that is over ([`OverAlert`]).
const RESOLVE_ALERT_JOB: &str = "Cloud:ResolveAlert";

static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 1] = [JobSpec {
    name: RESOLVE_ALERT_JOB,
    domain: JobDomain::Cloud,
    kind: JobKind::OneOff,
    queue: QueueName::Worker,
    timeout_ms: 300_000,
    allow_overlap: false,
    is_enterprise: false,
}];

/// How long that job leaves an alert to the check that queued it.
const LEFT_TO_ITS_CHECK_FOR: Duration = Duration::from_secs(30);

/// When it comes again after a try that failed.
const TRIED_AGAIN_IN: Duration = Duration::from_secs(60);

/// What `AlertStateTimeline`'s create refuses when the alert is in that state already.
const SAME_STATE: &str = "Alert state cannot be same as previous state.";

/// A project's alert states, as Node's `ResolvedStateUtil` reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlertStates {
    /// The states an alert is still open in (`getUnresolvedAlertStateIds`).
    pub unresolved: Vec<Uuid>,
    /// The state an alert is resolved by (`getResolvedAlertState`).
    pub resolved: Option<Uuid>,
}

/// The project's alert states, the archived ones too.
pub async fn alert_states(pool: &PgPool, project_id: Uuid) -> Result<AlertStates, DbError> {
    let Some(definition) = state_order::state_list_of_table("AlertState") else {
        return Err(DbError::Database(
            "No state list definition for AlertState".to_string(),
        ));
    };
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "_id", "name", "order"::float8 AS "order",
                  "isCreatedState", "isAcknowledgedState", "isResolvedState",
                  to_char("createdAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "createdAt"
           FROM "AlertState" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))?;
    let mut list = Vec::with_capacity(rows.len());
    for row in &rows {
        let read = |column: &str| -> Result<Value, sqlx::Error> {
            Ok(match column {
                "order" => json!(row.try_get::<Option<f64>, _>(column)?),
                "isCreatedState" | "isAcknowledgedState" | "isResolvedState" => {
                    json!(row.try_get::<Option<bool>, _>(column)?.unwrap_or(false))
                }
                _ => json!(row.try_get::<Option<String>, _>(column)?),
            })
        };
        let mut record = Map::new();
        for column in [
            "_id",
            "name",
            "order",
            "isCreatedState",
            "isAcknowledgedState",
            "isResolvedState",
            "createdAt",
        ] {
            record.insert(
                column.to_string(),
                read(column).map_err(|err| DbError::Database(err.to_string()))?,
            );
        }
        list.push(state_order::to_state_list_row(definition, &record));
    }
    let unresolved = state_order::sort_rows(&list)
        .into_iter()
        .filter(|row| {
            !row.id.is_empty()
                && !row.has("isResolvedState")
                && state_order::reached_built_in(definition, &list, row) != Some("isResolvedState")
        })
        .filter_map(|row| Uuid::parse_str(&row.id).ok())
        .collect();
    let resolved = state_order::built_in_row(&list, "isResolvedState")
        .and_then(|row| Uuid::parse_str(&row.id).ok());
    Ok(AlertStates {
        unresolved,
        resolved,
    })
}

/// The alert of `fingerprint` still open in the project, when there is one.
pub async fn open_alert(
    pool: &PgPool,
    project_id: Uuid,
    fingerprint: &str,
) -> Result<Option<Uuid>, DbError> {
    let states = alert_states(pool, project_id).await?;
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "Alert"
           WHERE "projectId" = $1 AND "seriesFingerprint" = $2
             AND "currentAlertStateId" = ANY($3) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(fingerprint)
    .bind(&states.unresolved)
    .fetch_optional(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))
}

/// The severity asked for, or the project's last one in order that is not archived.
pub async fn severity_id(
    pool: &PgPool,
    project_id: Uuid,
    asked: Option<Uuid>,
) -> Result<Option<Uuid>, DbError> {
    if let Some(severity) = asked {
        return Ok(Some(severity));
    }
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" IS NOT TRUE
           ORDER BY "order" DESC NULLS LAST, "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))
}

/// An alert to raise.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewAlert {
    /// Its project.
    pub project_id: Uuid,
    /// Its title.
    pub title: String,
    /// Its description.
    pub description: String,
    /// What caused it.
    pub root_cause: Option<String>,
    /// Its severity.
    pub severity_id: Uuid,
    /// What it is known by, so it is raised once.
    pub fingerprint: String,
    /// The on-call policies it pages.
    pub on_call_policy_ids: Vec<Uuid>,
    /// The people who own it.
    pub owner_user_ids: Vec<Uuid>,
    /// The teams who own it.
    pub owner_teams_ids: Vec<Uuid>,
    /// The OpenStack clouds it is on the Alerts page of.
    pub open_stack_cloud_ids: Vec<Uuid>,
    /// Its labels.
    pub label_ids: Vec<Uuid>,
}

/// The alert, created as OneUptime creates it (`AlertService.create` as root), its owners
/// passed to its hooks (`miscDataProps`); its id. None when this server opens no alert by itself:
/// what it would say is not told then.
pub async fn create_alert(deps: &ExecutorDeps, alert: &NewAlert) -> Result<Option<Uuid>, DbError> {
    if !deps.env.opens_automatically(AutomaticRecord::Alert) {
        tracing::debug!(
            project_id = %alert.project_id,
            fingerprint = %alert.fingerprint,
            "An alert is not raised: this server opens none by itself"
        );
        return Ok(None);
    }
    let mut data: PgRow = Map::new();
    data.insert("projectId".to_string(), json!(alert.project_id.to_string()));
    data.insert("title".to_string(), json!(alert.title));
    data.insert("description".to_string(), json!(alert.description));
    if let Some(root_cause) = &alert.root_cause {
        data.insert("rootCause".to_string(), json!(root_cause));
    }
    data.insert(
        "alertSeverityId".to_string(),
        json!(alert.severity_id.to_string()),
    );
    data.insert("seriesFingerprint".to_string(), json!(alert.fingerprint));
    data.insert("isCreatedAutomatically".to_string(), json!(true));
    for (column, ids) in [
        ("onCallDutyPolicies", &alert.on_call_policy_ids),
        ("openStackClouds", &alert.open_stack_cloud_ids),
        ("labels", &alert.label_ids),
    ] {
        if !ids.is_empty() {
            data.insert(
                column.to_string(),
                Value::Array(
                    ids.iter()
                        .map(|id| json!({"_id": id.to_string()}))
                        .collect(),
                ),
            );
        }
    }
    let mut create = CreateBy::new(data, InteractionProps::root());
    if !alert.owner_user_ids.is_empty() || !alert.owner_teams_ids.is_empty() {
        let ids = |ids: &[Uuid]| Value::Array(ids.iter().map(|id| json!(id.to_string())).collect());
        create
            .misc_data_props
            .insert("ownerUsers".to_string(), ids(&alert.owner_user_ids));
        create
            .misc_data_props
            .insert("ownerTeams".to_string(), ids(&alert.owner_teams_ids));
    }
    let table = find_table("Alert").ok_or_else(|| DbError::NotFound("Alert".to_string()))?;
    let created = deps.service.create_with(table, create).await?;
    Ok(created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok()))
}

/// An alert that is over: what it was opened for no longer is so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OverAlert {
    project_id: Uuid,
    alert_id: Uuid,
    /// Why it is over, as its timeline says it.
    root_cause: String,
}

impl OverAlert {
    /// The alert that a budget or a commitment names as `alert_id`, over for `root_cause`; none
    /// where that is no ID.
    pub(crate) fn named(project_id: Uuid, alert_id: &str, root_cause: &str) -> Option<Self> {
        Some(Self {
            project_id,
            alert_id: Uuid::parse_str(alert_id).ok()?,
            root_cause: root_cause.to_string(),
        })
    }

    fn job(&self) -> JobWithRecord {
        JobWithRecord {
            queue: QueueName::Worker.as_str(),
            idempotency_key: format!("cloud-alert-over:{}", self.alert_id),
            payload: json!({ "jobName": RESOLVE_ALERT_JOB, "isScheduledRun": false, "data": self }),
            held_for: LEFT_TO_ITS_CHECK_FOR,
        }
    }

    /// Resolves it, unless somebody resolved or deleted it before.
    async fn resolve(&self, deps: &ExecutorDeps) -> Result<(), DbError> {
        let (pool, project_id, alert_id) = (&deps.pool, self.project_id, self.alert_id);
        if !is_open(pool, project_id, alert_id).await? {
            return Ok(());
        }
        try_resolve_alert(&deps.service, pool, project_id, alert_id, &self.root_cause).await
    }
}

/// Runs `write`, after which nothing names the alerts `over` any more, and resolves them. What
/// fails of that is logged, and left to a job that is queued in the transaction of `write`.
pub(crate) async fn write_and_resolve(
    deps: &ExecutorDeps,
    write: Query<'_, Postgres, PgArguments>,
    over: &[OverAlert],
) -> Result<(), sqlx::Error> {
    let mut transaction = deps.pool.begin().await?;
    write.execute(&mut *transaction).await?;
    for alert in over {
        alert.job().queue_on(&mut transaction).await?;
    }
    transaction.commit().await?;
    for alert in over {
        let id = alert.alert_id;
        match alert.resolve(deps).await {
            Ok(()) => {
                if let Err(err) = alert.job().take_back(&deps.pool).await {
                    tracing::debug!("The job of alert {id}, which is resolved, stays: {err}");
                }
            }
            Err(err) => {
                tracing::error!(
                    alert_id = %id,
                    "Alert {id} could not be resolved, and is tried again within a minute: {err}"
                );
                one_failed("alerts", &err);
            }
        }
    }
    Ok(())
}

/// The alert of `fingerprint` that is open, for a check that finds what it says to be so: it stays
/// open from here on, also when it was still to be resolved.
pub(crate) async fn keep_open(
    pool: &PgPool,
    project_id: Uuid,
    fingerprint: &str,
) -> Result<Option<Uuid>, DbError> {
    let open = open_alert(pool, project_id, fingerprint).await?;
    if let Some(alert_id) = open {
        let over = OverAlert {
            project_id,
            alert_id,
            root_cause: String::new(),
        };
        let taken_back = over.job().take_back(pool).await;
        taken_back.map_err(|err| DbError::Database(err.to_string()))?;
    }
    Ok(open)
}

/// Resolves each alert, for a run that finds those again that are open still. What fails is logged.
async fn resolve_each(deps: &ExecutorDeps, over: Vec<OverAlert>) {
    for alert in over {
        if let Err(err) = alert.resolve(deps).await {
            let id = alert.alert_id;
            tracing::error!(
                alert_id = %id,
                "Alert {id} could not be resolved, and is tried again by the next run: {err}"
            );
            one_failed("alerts", &err);
        }
    }
}

/// Resolves, for `root_cause`, the open alerts whose fingerprint is `prefix`, then the ID of a row
/// of `table`, where that row is deleted.
pub(crate) async fn resolve_alerts_of_deleted(
    deps: &ExecutorDeps,
    prefix: &str,
    table: &str,
    root_cause: &str,
) -> Result<(), sqlx::Error> {
    let left = format!(
        r#"SELECT a."_id", a."projectId"
           FROM "AlertState" s
           JOIN "Alert" a ON a."currentAlertStateId" = s."_id" AND a."deletedAt" IS NULL
           WHERE s."isResolvedState" IS NOT TRUE
             AND split_part(a."seriesFingerprint", ':', 1) = $1
             AND NOT EXISTS (
                 SELECT 1 FROM "{table}" t
                 WHERE t."deletedAt" IS NULL
                   AND t."_id"::text = substring(a."seriesFingerprint" FROM '^[^:]*:([^:|]*)'))"#
    );
    let left: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(left))
        .bind(prefix)
        .fetch_all(&deps.pool)
        .await?;
    let over = left.into_iter().map(|(alert_id, project_id)| OverAlert {
        project_id,
        alert_id,
        root_cause: root_cause.to_string(),
    });
    resolve_each(deps, over.collect()).await;
    Ok(())
}

const BUDGET_DELETED: &str =
    "Resolved by OneUptime: the budget that raised this alert was deleted.";
const BUDGET_TURNED_OFF: &str =
    "Resolved by OneUptime: the budget that raised this alert was turned off.";
const COST_GROUP_DELETED: &str =
    "Resolved by OneUptime: the cost group that this alert's budget counted was deleted.";
const BUDGET_CHANGED: &str = "Resolved by OneUptime: the budget was changed, or what it counts was, and this alert no longer applies to it.";

/// Budgets of one kind: their table, and what their alerts' fingerprints begin with.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Budgets {
    table: &'static str,
    prefix: &'static str,
    /// Whether the budget `b` has nothing left to count, in SQL.
    counts_nothing: &'static str,
}

/// The budgets of connected clouds. One of a cost group stays when the group is deleted.
pub(crate) const CLOUD_BUDGETS: Budgets = Budgets {
    table: "CloudBudget",
    prefix: "cloud-budget",
    counts_nothing: r#"b."scope" = 'costGroup' AND b."cloudCostGroupId" IS NULL"#,
};

/// The budgets of OpenStack clouds and their projects.
pub(crate) const OPENSTACK_BUDGETS: Budgets = Budgets {
    table: "OpenStackBudget",
    prefix: "openstack-budget",
    counts_nothing: "FALSE",
};

impl Budgets {
    /// What an alert of a budget's window is known by, so it is raised once.
    pub(crate) fn fingerprint(
        self,
        budget_id: Uuid,
        window_key: &str,
        alert: &AlertKind,
    ) -> String {
        format!("{}:{budget_id}:{window_key}:{}", self.prefix, alert.key())
    }

    /// What a check of the budget decides ([`decide`]), once what is not so of it any more, as it
    /// was changed, is taken back ([`take_back`]): those alerts are resolved, and whom a notice told
    /// of a threshold is told again when it is passed again.
    pub(crate) async fn decide(
        self,
        deps: &ExecutorDeps,
        project_id: Uuid,
        budget_id: Uuid,
        input: DecideInput<'_>,
    ) -> Result<Decision, DbError> {
        let Some(taken_back) = take_back(&input) else {
            return Ok(decide(&input));
        };
        let TakenBack {
            window_key,
            alerts,
            alert_ids,
            mut state,
        } = taken_back;
        let mut over: BTreeSet<String> = alert_ids.into_iter().collect();
        let mut occurrences = Vec::new();
        for alert in &alerts {
            let fingerprint = self.fingerprint(budget_id, &window_key, alert);
            let open = open_alert(&deps.pool, project_id, &fingerprint).await?;
            over.extend(open.map(|alert_id| alert_id.to_string()));
            if let AlertKind::Threshold(threshold) = alert {
                occurrences.push(occurrence(&window_key, *threshold));
            }
        }
        state.alert_ids.retain(|alert_id| !over.contains(alert_id));
        let over: Vec<OverAlert> = over
            .iter()
            .filter_map(|alert_id| OverAlert::named(project_id, alert_id, BUDGET_CHANGED))
            .collect();
        let write = format!(
            r#"WITH "told" AS (
                   DELETE FROM "OwnerNotificationDelivery"
                   WHERE "kind" = $3 AND "eventId" = $1 AND "occurrence" = ANY($4)
               )
               UPDATE "{}"
               SET "alertState" = $2, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1"#,
            self.table
        );
        let write = sqlx::query(sqlx::AssertSqlSafe(write))
            .bind(budget_id)
            .bind(state.to_json())
            .bind(NOTICE_KIND)
            .bind(occurrences);
        write_and_resolve(deps, write, &over)
            .await
            .map_err(|err| DbError::Database(err.to_string()))?;
        Ok(decide(&DecideInput {
            state: Some(&state),
            ..input
        }))
    }

    /// Resolves the open alerts of the budgets that are not checked any more, as they are deleted,
    /// turned off or have nothing left to count: of all of them, or of `budget_id`. Such a budget
    /// forgets what it told, and whom, so it starts anew once it is checked again. What fails is
    /// logged; the next run finds the alert again, as it is still open then.
    pub(crate) async fn resolve_unchecked_alerts(
        self,
        deps: &ExecutorDeps,
        budget_id: Option<Uuid>,
    ) {
        if let Err(err) = self.try_resolve_unchecked_alerts(deps, budget_id).await {
            let table = self.table;
            tracing::error!("The alerts of each {table} that is gone or off are left open: {err}");
        }
    }

    async fn try_resolve_unchecked_alerts(
        self,
        deps: &ExecutorDeps,
        budget_id: Option<Uuid>,
    ) -> Result<(), sqlx::Error> {
        let Self {
            table,
            prefix,
            counts_nothing,
        } = self;
        let forget = format!(
            r#"WITH "unchecked" AS (
                   UPDATE "{table}" b
                   SET "alertState" = NULL, "updatedAt" = NOW(), "version" = b."version" + 1
                   WHERE b."alertState" IS NOT NULL AND (NOT b."isEnabled" OR ({counts_nothing}))
                     AND ($1::uuid IS NULL OR b."_id" = $1)
                   RETURNING b."_id"
               )
               DELETE FROM "OwnerNotificationDelivery"
               WHERE "kind" = $2 AND "eventId" IN (SELECT "_id" FROM "unchecked")"#
        );
        sqlx::query(sqlx::AssertSqlSafe(forget))
            .bind(budget_id)
            .bind(NOTICE_KIND)
            .execute(&deps.pool)
            .await?;
        let unchecked = format!(
            r#"SELECT a."_id", a."projectId", b."_id" IS NULL, b."isEnabled" IS NOT TRUE
               FROM "AlertState" s
               JOIN "Alert" a ON a."currentAlertStateId" = s."_id" AND a."deletedAt" IS NULL
               LEFT JOIN "{table}" b
                 ON b."_id"::text = split_part(a."seriesFingerprint", ':', 2)
                AND b."deletedAt" IS NULL
               WHERE s."isResolvedState" IS NOT TRUE
                 AND split_part(a."seriesFingerprint", ':', 1) = $1
                 AND ($2::text IS NULL OR split_part(a."seriesFingerprint", ':', 2) = $2)
                 AND (b."isEnabled" IS NOT TRUE OR ({counts_nothing}))"#
        );
        let unchecked: Vec<(Uuid, Uuid, bool, bool)> =
            sqlx::query_as(sqlx::AssertSqlSafe(unchecked))
                .bind(prefix)
                .bind(budget_id.map(|id| id.to_string()))
                .fetch_all(&deps.pool)
                .await?;
        let over = unchecked.into_iter().map(|unchecked| {
            let (alert_id, project_id, is_gone, is_off) = unchecked;
            let root_cause = match (is_gone, is_off) {
                (true, _) => BUDGET_DELETED,
                (_, true) => BUDGET_TURNED_OFF,
                _ => COST_GROUP_DELETED,
            };
            OverAlert {
                project_id,
                alert_id,
                root_cause: root_cause.to_string(),
            }
        });
        resolve_each(deps, over.collect()).await;
        Ok(())
    }
}

#[derive(Debug)]
struct ResolveAlert {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for ResolveAlert {
    /// What fails is no attempt of the job's: it comes again until the alert is resolved.
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let over = OverAlert::deserialize(&ctx.payload["data"])
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
        if let Err(err) = over.resolve(&self.deps).await {
            let reason = format!("Alert {} could not be resolved: {err}", over.alert_id);
            tracing::error!("{RESOLVE_ALERT_JOB}: {reason}");
            let wait = TRIED_AGAIN_IN;
            return Err(HandlerError::NotItsTurn { wait, reason });
        }
        Ok(JobExecutionResult {
            records_processed: 1,
            summary: format!("Alert {} is resolved.", over.alert_id),
        })
    }
}

/// Puts the job on the worker's executors.
pub(super) fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
    let executor = ResolveAlert { deps: deps.clone() };
    registry.register_job(RESOLVE_ALERT_JOB, Arc::new(executor));
}

/// Whether the alert is there and not resolved.
pub(crate) async fn is_open(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<bool, DbError> {
    let state: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))?;
    Ok(match state {
        None => false,
        Some(None) => true,
        Some(Some(state)) => alert_states(pool, project_id)
            .await?
            .unresolved
            .contains(&state),
    })
}

/// The alert resolved, with `root_cause`, for a caller that comes back to what failed.
pub(crate) async fn try_resolve_alert(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    root_cause: &str,
) -> Result<(), DbError> {
    let Some(resolved) = alert_states(pool, project_id).await?.resolved else {
        return Err(DbError::BadData(
            "No resolved state found for the project".to_string(),
        ));
    };
    let table = find_table("AlertStateTimeline")
        .ok_or_else(|| DbError::NotFound("AlertStateTimeline".to_string()))?;
    let mut data: PgRow = Map::new();
    data.insert("alertId".to_string(), json!(alert_id.to_string()));
    data.insert("projectId".to_string(), json!(project_id.to_string()));
    data.insert("alertStateId".to_string(), json!(resolved.to_string()));
    data.insert("rootCause".to_string(), json!(root_cause));
    match service
        .create_with(table, CreateBy::new(data, InteractionProps::root()))
        .await
    {
        Ok(_) => Ok(()),
        Err(DbError::BadData(message)) if message == SAME_STATE => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_budgets::decide::AnomalyDay;

    #[test]
    fn an_alert_is_known_by_its_budget_its_window_and_what_it_says() {
        let id = Uuid::nil();
        let day = AnomalyDay {
            account_row_id: "scope".to_string(),
            account_scope: "the costs its filter counts".to_string(),
            day: "2026-11-19".to_string(),
            anomalies: Vec::new(),
        };
        for (alert, key) in [
            (AlertKind::Threshold(80.0), "threshold-80"),
            (AlertKind::Projection, "projection"),
            (AlertKind::Anomaly(day), "anomaly-scope-2026-11-19"),
        ] {
            assert_eq!(
                CLOUD_BUDGETS.fingerprint(id, "2026-10/3", &alert),
                format!("cloud-budget:{id}:2026-10/3:{key}")
            );
            assert_eq!(
                OPENSTACK_BUDGETS.fingerprint(id, "2026-11", &alert),
                format!("openstack-budget:{id}:2026-11:{key}")
            );
        }
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;

    #[tokio::test]
    async fn cloud_budget_alerts_pg_create_open_severity_and_resolve_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(100));
        let deps = ExecutorDeps::new(pool.clone(), service, cache);

        let pid = Uuid::new_v4();
        let st_open = Uuid::new_v4();
        let st_res = Uuid::new_v4();
        let sev = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let team_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'BudAlert', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("ba-{}", pid.simple()))
        .execute(&pool)
        .await?;

        // One that is not there is no longer open, and what is no ID names none.
        let missing = OverAlert::named(pid, &Uuid::new_v4().to_string(), "done").ok_or("an ID")?;
        missing.resolve(&deps).await?;
        assert_eq!(OverAlert::named(pid, "not-uuid", "done"), None);

        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState", "createdAt", "updatedAt", "version")
               VALUES ($1, $3, 'Triggered', '#ff0000', 1, TRUE, FALSE, NOW(), NOW(), 1),
                      ($2, $3, 'Resolved', '#00aa00', 2, FALSE, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(st_open)
        .bind(st_res)
        .bind(pid)
        .execute(&pool)
        .await?;
        let archived = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "isArchived", "createdAt", "updatedAt", "version")
               VALUES ($1, $3, 'Warning', 'warn', '#ffaa00', 2, FALSE, NOW(), NOW(), 1),
                      ($2, $3, 'Info', 'info', '#00aaff', 3, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(sev)
        .bind(archived)
        .bind(pid)
        .execute(&pool)
        .await?;

        let states = alert_states(&pool, pid).await?;
        assert_eq!(states.resolved, Some(st_res));
        assert!(states.unresolved.contains(&st_open));
        assert_eq!(severity_id(&pool, pid, Some(sev)).await?, Some(sev));
        // One that is archived is picked only where it was asked for.
        assert_eq!(severity_id(&pool, pid, None).await?, Some(sev));
        assert_eq!(
            severity_id(&pool, pid, Some(archived)).await?,
            Some(archived)
        );
        assert!(open_alert(&pool, pid, "fp-1").await?.is_none());

        // Create an Alert directly with currentAlertStateId = st_open and test open_alert
        let aid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Alert" (
                   "_id", "projectId", "title", "seriesFingerprint",
                   "currentAlertStateId", "alertSeverityId", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'Budget exceeded', 'fp-1', $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(aid)
        .bind(pid)
        .bind(st_open)
        .bind(sev)
        .execute(&pool)
        .await?;
        assert_eq!(open_alert(&pool, pid, "fp-1").await?, Some(aid));

        // create_alert exercises all fields (root_cause, owner_user_ids, owner_teams_ids, relations)
        let _ = create_alert(
            &deps,
            &NewAlert {
                project_id: pid,
                title: "Cloud spend alert".into(),
                description: "Spend passed 90%".into(),
                root_cause: Some("EC2 surge".into()),
                severity_id: sev,
                fingerprint: "fp-2".into(),
                on_call_policy_ids: Vec::new(),
                owner_user_ids: vec![user_id],
                owner_teams_ids: vec![team_id],
                open_stack_cloud_ids: Vec::new(),
                label_ids: Vec::new(),
            },
        )
        .await;

        let over = OverAlert::named(pid, &aid.to_string(), "Back under budget").ok_or("an ID")?;
        write_and_resolve(&deps, sqlx::query("SELECT 1"), &[over]).await?;
        let resolved: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "AlertStateTimeline"
               WHERE "alertId" = $1 AND "alertStateId" = $2 AND "rootCause" = 'Back under budget'"#,
        )
        .bind(aid)
        .bind(st_res)
        .fetch_one(&pool)
        .await?;
        assert_eq!(resolved, 1);
        Ok(())
    }
}
