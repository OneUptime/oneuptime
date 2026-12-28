//! What goes with a data check, a reconciliation, a data product and a BI tool, made and kept in
//! step as the record is saved: a check's monitor, a reconciliation's two checks and its monitor,
//! a data product's monitor and its SLO, the monitor on a Power BI tool's failed refreshes.
//!
//! Every save brings them, over the Dashboard, the API, Terraform, the MCP server or a workflow,
//! and they are made as whoever saved the record, with their permissions. The record stays saved
//! when they cannot be made: whoever saved it is told why (`ou_db_pg::left_undone`), and its page
//! says that nobody is told of what it finds.
//!
//! Records that were saved without them get them at their next save, never by themselves: a
//! monitor may page people.

use super::bi::refresh_alert::sync_bi_refresh_alert;
use super::check_alerts::sync_data_check_alert;
use super::product_sync::sync_data_product;
use super::read_scope::db;
use super::reconciliation_sync::sync_data_reconciliation;
use crate::security_data_hooks::common::worker_job;
use async_trait::async_trait;
use chrono::Utc;
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_pg::left_undone::tell;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, PgService, UpdateBy,
};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::ExecutorDeps;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

/// The job that goes on with the records of a write that were too many for its answer.
pub const SET_UP_SAVED_RECORDS_JOB: &str = "DataObservability:SetUpSavedRecords";

/// Beside a save whose caller sets the record up itself, with others. No request can say it: a
/// name that begins with two underscores is the server's own.
pub(super) const SET_UP_BY_THE_CALLER: &str = "__setUpByTheCaller";

/// The most records of one write that are set up before it is answered.
const AT_ONCE: usize = 25;

/// The most that one run of the job sets up; the next run goes on with the others.
const PER_RUN: usize = 100;

/// How long a record's turn is waited for, and how long the server that has it may stop answering.
const TURN: Duration = Duration::from_secs(60);

/// Which record it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordKind {
    /// A data check.
    Check,
    /// A reconciliation.
    Reconciliation,
    /// A data product.
    DataProduct,
    /// A BI tool.
    BiTool,
}

impl RecordKind {
    /// What people call it.
    const fn noun(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Reconciliation => "reconciliation",
            Self::DataProduct => "data product",
            Self::BiTool => "BI tool",
        }
    }

    /// What goes with it.
    const fn goes_with(self) -> &'static str {
        match self {
            Self::Check | Self::BiTool => "monitor",
            Self::Reconciliation => "two checks and its monitor",
            Self::DataProduct => "monitor and its SLO",
        }
    }

    /// What nobody is told of while it has no monitor.
    const fn untold(self) -> &'static str {
        match self {
            Self::Check | Self::Reconciliation | Self::DataProduct => "when it goes wrong",
            Self::BiTool => "of its failed refreshes",
        }
    }

    /// Of the records `$1`, those that something goes with, each after its project: not a check
    /// without an alert and a monitor, not one that reads a side of a reconciliation, and not a
    /// BI tool that neither alerts nor has a monitor.
    const fn to_set_up_sql(self) -> &'static str {
        match self {
            Self::Check => {
                r#"SELECT "projectId", "_id" FROM "DataCheck"
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL AND "projectId" IS NOT NULL
                     AND "dataReconciliationId" IS NULL
                     AND (COALESCE("alertCondition", '') <> '' OR "monitorId" IS NOT NULL)"#
            }
            Self::Reconciliation => {
                r#"SELECT "projectId", "_id" FROM "DataReconciliation"
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL AND "projectId" IS NOT NULL"#
            }
            Self::DataProduct => {
                r#"SELECT "projectId", "_id" FROM "DataProduct"
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL AND "projectId" IS NOT NULL"#
            }
            Self::BiTool => {
                r#"SELECT "projectId", "_id" FROM "DataBiConnection"
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL AND "projectId" IS NOT NULL
                     AND ("refreshMonitorId" IS NOT NULL
                          OR ("tool" = 'Power BI' AND "alertOnFailedRefreshes" = true))"#
            }
        }
    }

    /// The name of the record `$1`, whether it has a monitor, and whether all it lacks is its SLO.
    const fn standing_sql(self) -> &'static str {
        match self {
            Self::Check => {
                r#"SELECT r."name", m."_id" IS NOT NULL, false FROM "DataCheck" r
                   LEFT JOIN "Monitor" m ON m."_id" = r."monitorId" AND m."deletedAt" IS NULL
                   WHERE r."_id" = $1"#
            }
            Self::Reconciliation => {
                r#"SELECT r."name", m."_id" IS NOT NULL, false FROM "DataReconciliation" r
                   LEFT JOIN "Monitor" m ON m."_id" = r."monitorId" AND m."deletedAt" IS NULL
                   WHERE r."_id" = $1"#
            }
            Self::DataProduct => {
                r#"SELECT r."name", m."_id" IS NOT NULL,
                          m."_id" IS NOT NULL AND r."serviceLevelObjectiveId" IS NULL
                   FROM "DataProduct" r
                   LEFT JOIN "Monitor" m ON m."_id" = r."monitorId" AND m."deletedAt" IS NULL
                   WHERE r."_id" = $1"#
            }
            Self::BiTool => {
                r#"SELECT r."name", m."_id" IS NOT NULL, false FROM "DataBiConnection" r
                   LEFT JOIN "Monitor" m ON m."_id" = r."refreshMonitorId" AND m."deletedAt" IS NULL
                   WHERE r."_id" = $1"#
            }
        }
    }
}

/// A record of a write: its project, and it.
type SavedRecord = (Uuid, Uuid);

/// What became of the records of one write.
#[derive(Debug, Default)]
pub(super) struct SetUpTogether {
    /// Those that were not set up, each with why.
    pub(super) failed: Vec<(Uuid, String)>,
    /// How many the job sets up now.
    pub(super) later: usize,
    /// How many were not tried, as none before them could be set up.
    pub(super) not_tried: usize,
}

/// Sets records up.
#[derive(Debug, Clone)]
pub struct SettingUp {
    service: PgService,
    pool: PgPool,
    turns: Semaphore,
}

impl SettingUp {
    /// Through `service`, one save of a record after another by `turns`.
    pub fn new(service: PgService, pool: PgPool, turns: Semaphore) -> Self {
        Self {
            service,
            pool,
            turns,
        }
    }

    /// Makes what goes with one record, or brings it in step, as `props`; the columns of the
    /// record that say what it is now. It goes on to its end when whoever asked for it leaves, so
    /// that nothing is made that the record does not know.
    pub async fn one(
        &self,
        kind: RecordKind,
        project_id: Uuid,
        id: Uuid,
        props: &InteractionProps,
    ) -> Result<Map<String, Value>, DbError> {
        let (this, props) = (self.clone(), props.clone());
        ou_runtime::requests::spawn(async move { this.in_turn(kind, project_id, id, &props).await })
            .await
            .map_err(|stopped| {
                DbError::Database(format!("setting up a {} stopped: {stopped}", kind.noun()))
            })?
    }

    /// Two saves at once would make two monitors: the second waits, and finds the first's.
    async fn in_turn(
        &self,
        kind: RecordKind,
        project_id: Uuid,
        id: Uuid,
        props: &InteractionProps,
    ) -> Result<Map<String, Value>, DbError> {
        let turn = LockRequest {
            lock_timeout: Some(TURN),
            acquire_timeout: Some(TURN),
            ..LockRequest::new("DataObservabilitySetUp", id.to_string())
        };
        let turn = match self.turns.lock(turn).await {
            Ok(turn) => Some(turn),
            Err(error) => {
                tracing::error!(%project_id, record_id = %id, %error, "could not wait for the other saves of a {}: it is set up beside them", kind.noun());
                None
            }
        };
        let set_up = self.set_up(kind, project_id, id, props).await;
        if let Some(turn) = &turn {
            if let Err(error) = self.turns.release(turn).await {
                tracing::warn!(%project_id, record_id = %id, %error, "a {}'s turn runs out on its own", kind.noun());
            }
        }
        set_up
    }

    async fn set_up(
        &self,
        kind: RecordKind,
        project_id: Uuid,
        id: Uuid,
        props: &InteractionProps,
    ) -> Result<Map<String, Value>, DbError> {
        let (service, pool) = (&self.service, &self.pool);
        let columns = match kind {
            RecordKind::Check => {
                let monitor = sync_data_check_alert(service, pool, project_id, id, props).await?;
                json!({ "monitorId": monitor.map(|id| id.to_string()) })
            }
            RecordKind::Reconciliation => {
                sync_data_reconciliation(service, pool, project_id, id, props, Utc::now())
                    .await?
                    .to_json()
            }
            RecordKind::DataProduct => sync_data_product(service, pool, project_id, id, props)
                .await?
                .to_json(),
            RecordKind::BiTool => {
                let monitor = sync_bi_refresh_alert(service, pool, project_id, id, props).await?;
                json!({ "refreshMonitorId": monitor.map(|id| id.to_string()) })
            }
        };
        Ok(match columns {
            Value::Object(columns) => columns,
            _ => Map::new(),
        })
    }

    /// Sets up the records of one write: the first of them now, and the others by a job, or a
    /// long list would keep its answer waiting. When none of the first could be set up, the
    /// others are left alone: what stands in the way is the same for them.
    pub(super) async fn together(
        &self,
        kind: RecordKind,
        records: &[SavedRecord],
        props: &InteractionProps,
    ) -> Result<SetUpTogether, DbError> {
        let (now, later) = records.split_at(records.len().min(AT_ONCE));
        let mut became = SetUpTogether::default();
        for &(project_id, id) in now {
            if let Err(error) = self.one(kind, project_id, id, props).await {
                became.failed.push((id, why(kind, id, &error)));
            }
        }
        if became.failed.len() == now.len() {
            became.not_tried = later.len();
        } else if !later.is_empty() {
            let rest = set_up_saved_records_job(kind, later.to_vec(), props.clone());
            queue(&self.pool, &rest).await?;
            became.later = later.len();
        }
        Ok(became)
    }

    /// The records `ids` that a write by `props` saved: set up, and whoever saved them told what
    /// was not. The columns of the last one set up here, which is the only one of a create.
    async fn after_save(
        &self,
        kind: RecordKind,
        ids: &[Uuid],
        props: &InteractionProps,
    ) -> Result<Map<String, Value>, DbError> {
        if ids.is_empty() {
            return Ok(Map::new());
        }
        let records: Vec<SavedRecord> = sqlx::query_as(kind.to_set_up_sql())
            .bind(ids)
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        if let [(project_id, id)] = records.as_slice() {
            return match self.one(kind, *project_id, *id, props).await {
                Ok(columns) => Ok(columns),
                Err(error) => {
                    tell(&self.left_undone(kind, *id, &why(kind, *id, &error)).await?);
                    Ok(Map::new())
                }
            };
        }
        let became = self.together(kind, &records, props).await?;
        for (id, why) in &became.failed {
            tell(&self.left_undone(kind, *id, why).await?);
        }
        if let Some(sentence) = became.of_the_others(kind) {
            tell(&sentence);
        }
        Ok(Map::new())
    }

    /// What whoever saved a record is told when it was not set up.
    async fn left_undone(&self, kind: RecordKind, id: Uuid, why: &str) -> Result<String, DbError> {
        let standing: Option<(Option<String>, bool, bool)> = sqlx::query_as(kind.standing_sql())
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        let (name, has_monitor, lacks_only_its_slo) = standing.unwrap_or_default();
        let (name, noun, goes_with) = (name.unwrap_or_default(), kind.noun(), kind.goes_with());
        Ok(if lacks_only_its_slo {
            format!("The {noun} \"{name}\" is saved and its monitor watches it, but its SLO could not be made. {why}")
        } else if has_monitor {
            format!(
                "The {noun} \"{name}\" is saved, but its {goes_with} could not follow it. {why}"
            )
        } else {
            let untold = kind.untold();
            format!("The {noun} \"{name}\" is saved, but nobody is told {untold}, as its {goes_with} could not be made. {why}")
        })
    }
}

impl SetUpTogether {
    /// What is said of the records after the first ones.
    pub(super) fn of_the_others(&self, kind: RecordKind) -> Option<String> {
        let noun = kind.noun();
        if self.later > 0 {
            return Some(format!(
                "{} more of the saved {noun}s are being set up now: that takes some minutes, and the page of each says what became of it.",
                self.later
            ));
        }
        (self.not_tried > 0).then(|| {
            format!(
                "{} more of the saved {noun}s were not set up either, as none of the first {} could be.",
                self.not_tried,
                self.failed.len()
            )
        })
    }
}

/// Why a record was not set up, as its person is told: never the database's own words.
fn why(kind: RecordKind, id: Uuid, error: &DbError) -> String {
    if let DbError::Database(_) = error {
        let noun = kind.noun();
        tracing::error!(record_id = %id, %error, "could not set up a {noun} that was saved");
        return format!("OneUptime failed to write it. Save the {noun} again.");
    }
    error.to_string()
}

/// What the job is handed: the records it still sets up, and who saved them.
#[derive(Debug, Serialize, Deserialize)]
struct RecordsToSetUp {
    kind: RecordKind,
    records: Vec<SavedRecord>,
    props: InteractionProps,
}

/// The job that sets up `records`, each named after its project, as `props`, who saved them.
pub fn set_up_saved_records_job(
    kind: RecordKind,
    records: Vec<(Uuid, Uuid)>,
    props: InteractionProps,
) -> EnqueueJob {
    let data = json!(RecordsToSetUp {
        kind,
        records,
        props,
    });
    worker_job(SET_UP_SAVED_RECORDS_JOB, data, Duration::ZERO, None)
}

async fn queue(pool: &PgPool, job: &EnqueueJob) -> Result<(), DbError> {
    PgJobQueue::new(pool.clone())
        .enqueue(job)
        .await
        .map(drop)
        .map_err(|error| DbError::Database(error.to_string()))
}

/// Runs [`SET_UP_SAVED_RECORDS_JOB`].
#[derive(Debug)]
pub struct SetUpSavedRecordsExecutor {
    deps: ExecutorDeps,
}

impl SetUpSavedRecordsExecutor {
    /// The executor, reaching `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for SetUpSavedRecordsExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let mut left: RecordsToSetUp = serde_json::from_value(data.clone()).map_err(|error| {
            HandlerError::failed_because(
                format!("The job does not say what to set up: {error}"),
                &error,
            )
        })?;
        let setting_up = SettingUp::new(
            (*self.deps.service).clone(),
            self.deps.pool.clone(),
            Semaphore::from_backend(self.deps.valkey.as_deref()),
        );
        let later = left.records.split_off(left.records.len().min(PER_RUN));
        let mut set_up = 0;
        for &(project_id, id) in &left.records {
            match setting_up.one(left.kind, project_id, id, &left.props).await {
                Ok(_) => set_up += 1,
                // Its page says that nobody is told of what it finds.
                Err(error) => {
                    tracing::warn!(%project_id, record_id = %id, %error, "a {} that was saved is not set up", left.kind.noun());
                }
            }
        }
        let summary = format!(
            "Set up {set_up} of {} saved {}s, {} left",
            left.records.len(),
            left.kind.noun(),
            later.len()
        );
        if !later.is_empty() {
            let rest = set_up_saved_records_job(left.kind, later, left.props);
            queue(&self.deps.pool, &rest)
                .await
                .map_err(|error| HandlerError::caused_by(&error))?;
        }
        Ok(JobExecutionResult {
            records_processed: set_up,
            summary,
        })
    }
}

/// The hooks of a table whose records something goes with.
#[derive(Debug, Clone)]
pub(crate) struct SetUpOnSaveHooks {
    kind: RecordKind,
    pool: Option<PgPool>,
    turns: Semaphore,
}

impl SetUpOnSaveHooks {
    /// The hooks of the table of `kind`, for the database `pool`.
    pub(crate) fn new(kind: RecordKind, pool: Option<PgPool>, turns: Semaphore) -> Self {
        Self { kind, pool, turns }
    }

    /// Sets up what was saved. A save by OneUptime itself is left alone: it makes the checks of a
    /// dbt project and of a reconciliation, which nobody has asked an alert for.
    async fn after_save(
        &self,
        ctx: HookContext<'_>,
        ids: &[Uuid],
        props: &InteractionProps,
        misc_data_props: &Map<String, Value>,
    ) -> Map<String, Value> {
        let Some(pool) = &self.pool else {
            return Map::new();
        };
        if props.is_root || misc_data_props.contains_key(SET_UP_BY_THE_CALLER) {
            return Map::new();
        }
        let setting_up = SettingUp::new(ctx.service.clone(), pool.clone(), self.turns.clone());
        match setting_up.after_save(self.kind, ids, props).await {
            Ok(columns) => columns,
            // The record is saved: what it is not told of here, its page says.
            Err(error) => {
                let noun = self.kind.noun();
                tracing::error!(%error, "could not set up what goes with a saved {noun}");
                tell(&format!(
                    "The {noun} is saved, but OneUptime failed to set up its {}. Save the {noun} again.",
                    self.kind.goes_with()
                ));
                Map::new()
            }
        }
    }
}

#[async_trait]
impl ModelHooks for SetUpOnSaveHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let id = created
            .get("_id")
            .and_then(relation_id::read)
            .and_then(|id| Uuid::parse_str(&id).ok());
        if let Some(id) = id {
            let CreateBy {
                props,
                misc_data_props,
                ..
            } = &on_create.create_by;
            created.extend(self.after_save(ctx, &[id], props, misc_data_props).await);
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let UpdateBy {
            props,
            misc_data_props,
            ..
        } = &on_update.update_by;
        self.after_save(ctx, updated_ids, props, misc_data_props)
            .await;
        Ok(())
    }
}
