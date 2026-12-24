//! What a change of a monitor leaves open that the monitor can no longer resolve itself: what a
//! criteria opened that was taken out of it, and what all of them opened once the monitor is
//! archived or turned off.
//!
//! The server that saves the change resolves it at once. The job [`RESOLVE_LEFT_OPEN_JOB`] goes
//! with the change, and resolves what could not be resolved then ([`ou_workers::after_a_change`]).

use super::*;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::list_order::in_list_order;
use ou_db_pg::StepsLeft;
use ou_model_hooks::monitor_template_change::{running_criteria_change, ResolvedRecords};
use ou_workers::after_a_change::job_of_change;
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::queues::QueueName;
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};

/// The job that resolves what a change of a monitor left open.
pub const RESOLVE_LEFT_OPEN_JOB: &str = "Monitor:ResolveWhatIsLeftOpen";

static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 1] = [JobSpec {
    name: RESOLVE_LEFT_OPEN_JOB,
    domain: JobDomain::Monitor,
    kind: JobKind::OneOff,
    queue: QueueName::Worker,
    timeout_ms: 300_000,
    allow_overlap: false,
    is_enterprise: false,
}];

/// What one change of a monitor leaves open, as its job is told.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LeftOpen {
    pub(super) project_id: Uuid,
    pub(super) monitor_id: Uuid,
    /// When the monitor was changed.
    pub(super) changed_at: DateTime<Utc>,
    pub(super) records: Vec<LeftRecords>,
}

/// The records a change leaves open for one reason.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LeftRecords {
    /// What opened them.
    pub(super) of: AutoResolveTemplateIds,
    /// Why an incident of them is resolved, as it says itself.
    pub(super) incident_cause: String,
    /// The same of an alert.
    pub(super) alert_cause: String,
    /// Whether they are of a criteria that was changed: a change of the monitor's template counts
    /// those.
    pub(super) is_by_criteria: bool,
}

impl LeftOpen {
    /// The job that goes with the change.
    pub(super) fn job(&self) -> JobWithRecord {
        job_of_change(RESOLVE_LEFT_OPEN_JOB, self)
    }

    /// Resolves it, and answers how many records it resolved. What could not be resolved is said to
    /// be `left`.
    ///
    /// `own` is given when the change was a while ago: what the monitor resolves itself by then,
    /// which is left to it. So is what somebody opened again since the change.
    pub(super) async fn resolve(
        &self,
        pool: &PgPool,
        service: &PgService,
        own: Option<&AutoResolveTemplateIds>,
        left: &StepsLeft,
    ) -> u64 {
        let mut count = 0;
        for records in &self.records {
            let open = OpenRecords {
                project_id: self.project_id,
                monitor_id: self.monitor_id,
                of: &records.of,
                own,
                not_resolved_since: own.map(|_| self.changed_at),
            };
            let causes = (
                records.incident_cause.as_str(),
                records.alert_cause.as_str(),
            );
            let resolved = open.resolve(pool, service, causes, left).await;
            count += resolved.incidents + resolved.alerts;
            // A change of the monitors' template counts what its own criteria left open.
            if let Some(change) = running_criteria_change().filter(|_| records.is_by_criteria) {
                change.count(resolved);
            }
        }
        count
    }

    /// What the monitor resolves itself by now: a criteria may be back in it, and it may be
    /// checked again.
    async fn own(&self, pool: &PgPool) -> Result<AutoResolveTemplateIds, sqlx::Error> {
        let steps: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "monitorSteps" FROM "Monitor"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
                 AND NOT COALESCE("isArchived", false)
                 AND NOT COALESCE("disableActiveMonitoring", false)"#,
        )
        .bind(self.monitor_id)
        .fetch_optional(pool)
        .await?;
        Ok(extract_auto_resolve_templates(steps.flatten().as_ref()))
    }
}

/// How many of the open records of a monitor are read at a time.
const RECORDS_IN_A_PAGE: i64 = 500;

/// Open records of a monitor that its criteria would have resolved, and that nothing resolves now.
#[derive(Debug, Clone, Copy)]
pub struct OpenRecords<'a> {
    /// The monitor's project.
    pub project_id: Uuid,
    /// The monitor.
    pub monitor_id: Uuid,
    /// What opened them.
    pub of: &'a AutoResolveTemplateIds,
    /// What the monitor resolves itself: that is left to it.
    pub own: Option<&'a AutoResolveTemplateIds>,
    /// What was resolved at that moment or later, and is open, was opened again by somebody: that
    /// is left to them.
    pub not_resolved_since: Option<DateTime<Utc>>,
}

/// An open record: its id, the criteria that opened it, and the template of an incident.
type OpenRecord = (Uuid, Option<String>, Option<String>);

/// An incident or an alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Incident,
    Alert,
}

impl Kind {
    const fn states(self) -> &'static str {
        match self {
            Self::Incident => "IncidentState",
            Self::Alert => "AlertState",
        }
    }

    const fn timeline(self) -> &'static str {
        match self {
            Self::Incident => "IncidentStateTimeline",
            Self::Alert => "AlertStateTimeline",
        }
    }

    /// The timeline's columns of the record and of its state.
    const fn timeline_columns(self) -> (&'static str, &'static str) {
        match self {
            Self::Incident => ("incidentId", "incidentStateId"),
            Self::Alert => ("alertId", "alertStateId"),
        }
    }

    /// Reads those of the monitor `$1` of the project `$2` that are in one of the states `$3`, but
    /// not those that were in another at the moment `$4` or later: `$6` of them, the ones that
    /// follow the record `$5`.
    const fn open_records(self) -> &'static str {
        match self {
            Self::Incident => {
                r#"SELECT r."_id", r."createdCriteriaId", r."createdIncidentTemplateId"
                   FROM "Incident" r
                   JOIN "IncidentMonitor" im ON im."incidentId" = r."_id"
                   WHERE im."monitorId" = $1 AND r."projectId" = $2
                     AND r."currentIncidentStateId" = ANY($3) AND r."deletedAt" IS NULL
                     AND NOT EXISTS (
                         SELECT 1 FROM "IncidentStateTimeline" t
                         WHERE t."incidentId" = r."_id" AND t."createdAt" >= $4
                           AND t."incidentStateId" <> ALL($3))
                     AND r."_id" > $5
                   ORDER BY r."_id" LIMIT $6"#
            }
            Self::Alert => {
                r#"SELECT r."_id", r."createdCriteriaId", NULL::varchar
                   FROM "Alert" r
                   WHERE r."monitorId" = $1 AND r."projectId" = $2
                     AND r."currentAlertStateId" = ANY($3) AND r."deletedAt" IS NULL
                     AND NOT EXISTS (
                         SELECT 1 FROM "AlertStateTimeline" t
                         WHERE t."alertId" = r."_id" AND t."createdAt" >= $4
                           AND t."alertStateId" <> ALL($3))
                     AND r."_id" > $5
                   ORDER BY r."_id" LIMIT $6"#
            }
        }
    }

    /// Whether `templates` resolve the record that `criteria` opened, an incident from `template`.
    fn is_resolved_by(
        self,
        templates: &AutoResolveTemplateIds,
        criteria: Option<&str>,
        template: Option<&str>,
    ) -> bool {
        match self {
            Self::Incident => templates.matches_incident(criteria, template),
            Self::Alert => templates.matches_alert(criteria),
        }
    }
}

impl OpenRecords<'_> {
    /// Resolves all of them, an incident for the first of `causes` and an alert for the second, with
    /// a line of their state timeline each, which `service` writes with all that follows a resolve.
    /// Answers how many it resolved. One that could not be costs the others nothing, and is said to
    /// be `left`.
    pub async fn resolve(
        self,
        pool: &PgPool,
        service: &PgService,
        (incident_cause, alert_cause): (&str, &str),
        left: &StepsLeft,
    ) -> ResolvedRecords {
        let mut resolved = ResolvedRecords::default();
        if !self.of.incidents.is_empty() {
            resolved.incidents = self
                .resolve_all(pool, service, Kind::Incident, incident_cause, left)
                .await;
        }
        if !self.of.alerts.is_empty() {
            resolved.alerts = self
                .resolve_all(pool, service, Kind::Alert, alert_cause, left)
                .await;
        }
        resolved
    }

    /// Puts those of `kind` in the project's resolved state, because of `cause`.
    async fn resolve_all(
        self,
        pool: &PgPool,
        service: &PgService,
        kind: Kind,
        cause: &str,
        left: &StepsLeft,
    ) -> u64 {
        let states = load_project_state_ids(pool, kind.states(), self.project_id).await;
        let states = left.or_left(
            states,
            None,
            "What a monitor had open is not resolved: the project's states could not be read",
        );
        let Some((resolved, open)) = states else {
            return 0;
        };
        let mut count = 0;
        let mut after = Uuid::nil();
        loop {
            let page = left.or_left(
                self.page(pool, kind, &open, after).await,
                Vec::new(),
                "What a monitor had open is not resolved: it could not be read",
            );
            let Some((last, _, _)) = page.last() else {
                return count;
            };
            after = *last;
            for record in &page {
                if self.is_wanted(kind, record)
                    && self
                        .write(service, kind, record.0, resolved, cause, left)
                        .await
                {
                    count += 1;
                }
            }
        }
    }

    /// The monitor's records of `kind` in one of the states `open` that follow the record `after`.
    async fn page(
        self,
        pool: &PgPool,
        kind: Kind,
        open: &[Uuid],
        after: Uuid,
    ) -> Result<Vec<OpenRecord>, sqlx::Error> {
        sqlx::query_as(kind.open_records())
            .bind(self.monitor_id)
            .bind(self.project_id)
            .bind(open)
            .bind(self.not_resolved_since)
            .bind(after)
            .bind(RECORDS_IN_A_PAGE)
            .fetch_all(pool)
            .await
    }

    /// Whether an open record is one of them.
    fn is_wanted(self, kind: Kind, (_, criteria, template): &OpenRecord) -> bool {
        let is_of =
            |templates| kind.is_resolved_by(templates, criteria.as_deref(), template.as_deref());
        is_of(self.of) && !self.own.is_some_and(is_of)
    }

    /// Puts the record `id` in the state `resolved`, and answers whether it did.
    async fn write(
        self,
        service: &PgService,
        kind: Kind,
        id: Uuid,
        resolved: Uuid,
        cause: &str,
        left: &StepsLeft,
    ) -> bool {
        let Some(timeline) = find_table(kind.timeline()) else {
            return false;
        };
        let (record_column, state_column) = kind.timeline_columns();
        let line = Map::from_iter([
            ("projectId".to_string(), json!(self.project_id)),
            (record_column.to_string(), json!(id)),
            (state_column.to_string(), json!(resolved)),
            ("rootCause".to_string(), json!(cause)),
        ]);
        let line = CreateBy::new(line, InteractionProps::root());
        let written = service.create_with(timeline, line).await;
        if let Err(error) = &written {
            tracing::warn!(
                monitor_id = %self.monitor_id,
                record_id = %id,
                %error,
                "What a monitor had open could not be resolved ({kind:?})"
            );
            left.leave_unless_refused(error);
        }
        written.is_ok()
    }
}

/// The project's resolved state in `state_table`, and those a record is open in; none for a project
/// that has no such state, whose records nothing can resolve.
async fn load_project_state_ids(
    pool: &PgPool,
    state_table: &str,
    project_id: Uuid,
) -> Result<Option<(Uuid, Vec<Uuid>)>, sqlx::Error> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "order", COALESCE("isResolvedState", FALSE) AS "isResolvedState"
           FROM "{state_table}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY {}"#,
        in_list_order(state_table)
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut resolved: Option<(Uuid, Option<i16>)> = None;
    let mut states: Vec<(Uuid, Option<i16>, bool)> = Vec::with_capacity(rows.len());
    for row in rows {
        let (id, order, is_resolved) = (
            row.try_get("_id")?,
            row.try_get("order")?,
            row.try_get("isResolvedState")?,
        );
        if resolved.is_none() && is_resolved {
            resolved = Some((id, order));
        }
        states.push((id, order, is_resolved));
    }
    let Some((resolved_id, resolved_order)) = resolved else {
        return Ok(None);
    };
    let unresolved: Vec<Uuid> = states
        .into_iter()
        .filter(|&(_, order, is_resolved)| {
            !is_resolved && !matches!((order, resolved_order), (Some(o), Some(r)) if o >= r)
        })
        .map(|(id, _, _)| id)
        .collect();
    Ok((!unresolved.is_empty()).then_some((resolved_id, unresolved)))
}

#[derive(Debug)]
struct ResolveLeftOpen {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for ResolveLeftOpen {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let left = LeftOpen::deserialize(&ctx.payload["data"])
            .map_err(|error| HandlerError::Failed(error.to_string()))?;
        let pool = &self.deps.pool;
        let own = left
            .own(pool)
            .await
            .map_err(|error| HandlerError::Failed(error.to_string()))?;
        let undone = StepsLeft::default();
        let service = &self.deps.service;
        let count = left.resolve(pool, service, Some(&own), &undone).await;
        if undone.are_any() {
            return Err(HandlerError::Failed(format!(
                "Not all that monitor {} had left open could be resolved: the log says why.",
                left.monitor_id
            )));
        }
        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!(
                "Resolved {count} incidents and alerts that monitor {} had left open.",
                left.monitor_id
            ),
        })
    }
}

/// Puts the job on the worker's executors.
pub(crate) fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
    let executor = ResolveLeftOpen { deps: deps.clone() };
    registry.register_job(RESOLVE_LEFT_OPEN_JOB, Arc::new(executor));
}
