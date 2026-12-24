//! What the burn rate rules and policy tiers of SLOs have open once nothing raises it any more. An
//! SLO that is disabled, archived or deleted is not evaluated, a rule or a tier that is disabled or
//! deleted is not read, and one whose switch is off raises nothing of that kind: nothing else would
//! resolve what was open then, nor end its on-call escalations.
//!
//! The server that makes the change closes it at once. The job [`CLOSE_LEFT_OPEN_JOB`] goes with the
//! change, and closes what could not be closed then ([`ou_workers::after_a_change`]). It closes what
//! the servers before left open too, once after an upgrade ([`queue_what_was_left_open`]).

use crate::slo_evaluator::{
    clear_open_output_state, open_slo_series, resolve_open_source_records, SloOutput, SloRecordsDb,
    SourceKind, SLO_ARCHIVED_ROOT_CAUSE, SLO_DISABLED_OR_DELETED_ROOT_CAUSE,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{PgService, StepsLeft};
use ou_workers::after_a_change::{job_of_change, settle};
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::queues::QueueName;
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use uuid::Uuid;

/// The job that closes what a change of an SLO, a rule or a tier left open.
pub const CLOSE_LEFT_OPEN_JOB: &str = "Slo:CloseWhatIsLeftOpen";

static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 1] = [JobSpec {
    name: CLOSE_LEFT_OPEN_JOB,
    domain: JobDomain::Slo,
    kind: JobKind::OneOff,
    queue: QueueName::Worker,
    timeout_ms: 300_000,
    allow_overlap: false,
    is_enterprise: false,
}];

/// Outputs of a rule or a tier that close, each with what its records say closed them.
pub(super) type Closing = Vec<(SloOutput, &'static str)>;

/// Both outputs, whose records say `root_cause`.
pub(super) fn both(root_cause: &'static str) -> Closing {
    SloOutput::BOTH.map(|output| (output, root_cause)).to_vec()
}

/// What the records of a rule or a tier say closed them once it was disabled.
pub(super) const fn disabled_root_cause(kind: SourceKind, output: SloOutput) -> &'static str {
    match (kind, output) {
        (SourceKind::BurnRateRule, SloOutput::Alert) => {
            "Alert auto-resolved because the SLO burn rate rule that created it was disabled."
        }
        (SourceKind::BurnRateRule, SloOutput::Incident) => {
            "Incident auto-resolved because the SLO burn rate rule that declared it was disabled."
        }
        (SourceKind::PolicyTier, _) => {
            "Auto-resolved because the error budget policy tier that raised it was disabled."
        }
    }
}

/// What the records of a rule or a tier say closed them once it stopped raising their kind.
pub(super) const fn switched_off_root_cause(kind: SourceKind, output: SloOutput) -> &'static str {
    match (kind, output) {
        (SourceKind::BurnRateRule, SloOutput::Alert) => {
            "Alert auto-resolved because the SLO burn rate rule that created it no longer raises alerts."
        }
        (SourceKind::BurnRateRule, SloOutput::Incident) => {
            "Incident auto-resolved because the SLO burn rate rule that declared it no longer declares incidents."
        }
        (SourceKind::PolicyTier, SloOutput::Alert) => {
            "Alert auto-resolved because the error budget policy tier that raised it no longer raises alerts."
        }
        (SourceKind::PolicyTier, SloOutput::Incident) => {
            "Incident auto-resolved because the error budget policy tier that declared it no longer declares incidents."
        }
    }
}

/// What the records of a rule or a tier say closed them once it was deleted.
pub(super) const fn deleted_root_cause(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::BurnRateRule => {
            "Auto-resolved because the SLO burn rate rule that created it was deleted."
        }
        SourceKind::PolicyTier => {
            "Auto-resolved because the error budget policy tier that raised it was deleted."
        }
    }
}

/// A burn rate rule or a policy tier of an SLO.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Source {
    pub(super) slo_id: Uuid,
    pub(super) kind: SourceKind,
    pub(super) id: Uuid,
}

impl Source {
    /// The rule or tier whose records carry `fingerprint` ([`SourceKind::fingerprint`]).
    fn of_fingerprint(fingerprint: &str) -> Option<Self> {
        let mut parts = fingerprint.strip_prefix("slo:")?.split(':');
        let (slo, kind, id, None) = (parts.next()?, parts.next()?, parts.next()?, parts.next())
        else {
            return None;
        };
        let source = Self {
            slo_id: Uuid::parse_str(slo).ok()?,
            kind: match kind {
                "burn-rule" => SourceKind::BurnRateRule,
                "policy-tier" => SourceKind::PolicyTier,
                _ => return None,
            },
            id: Uuid::parse_str(id).ok()?,
        };
        (source.kind.fingerprint(source.slo_id, source.id) == fingerprint).then_some(source)
    }

    /// The outputs it does not raise as things stand, and why: all of them when it or its SLO is
    /// gone or not evaluated. What it raises, the evaluation resolves.
    async fn closing(self, pool: &PgPool) -> Result<Closing, sqlx::Error> {
        type Flag = Option<bool>;
        // Of the SLO, whether it is enabled and whether it is archived; of the source, whether it
        // is enabled, raises alerts and declares incidents. Nothing where there is none.
        let sql = format!(
            r#"SELECT s."isEnabled", s."isArchived", r."isEnabled", r."shouldCreateAlert",
                 r."shouldCreateIncident"
               FROM (SELECT $1::uuid AS "slo", $2::uuid AS "source") ids
               LEFT JOIN "ServiceLevelObjective" s ON s."_id" = ids."slo" AND s."deletedAt" IS NULL
               LEFT JOIN "{}" r ON r."_id" = ids."source" AND r."deletedAt" IS NULL"#,
            self.kind.table()
        );
        let (slo_is_on, is_archived, is_on, alerts, incidents): (Flag, Flag, Flag, Flag, Flag) =
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(self.slo_id)
                .bind(self.id)
                .fetch_one(pool)
                .await?;
        if is_archived == Some(true) {
            return Ok(both(SLO_ARCHIVED_ROOT_CAUSE));
        }
        if slo_is_on != Some(true) {
            return Ok(both(SLO_DISABLED_OR_DELETED_ROOT_CAUSE));
        }
        let Some(is_on) = is_on else {
            return Ok(both(deleted_root_cause(self.kind)));
        };
        let raises = |output| match output {
            SloOutput::Alert => alerts == Some(true),
            SloOutput::Incident => incidents == Some(true),
        };
        let closing = SloOutput::BOTH.into_iter().filter_map(|output| {
            if !is_on {
                Some((output, disabled_root_cause(self.kind, output)))
            } else if !raises(output) {
                Some((output, switched_off_root_cause(self.kind, output)))
            } else {
                None
            }
        });
        Ok(closing.collect())
    }

    /// Closes what it has open and does not raise as things stand.
    async fn close_unraised(self, db: SloRecordsDb<'_>, project_id: Uuid, left: &StepsLeft) {
        let message = "What an SLO left open is not closed: whether it is evaluated is unknown";
        let closing = left.or_left(self.closing(db.pool).await, Vec::new(), message);
        self.close(db, project_id, &closing, left).await;
    }

    /// Resolves what it has open of the outputs in `closing`, and forgets that it had them open:
    /// switched on again, it raises them again. An output that could not be closed is said to be
    /// `left`, and is not forgotten: the evaluation would raise a second record on top.
    async fn close(
        self,
        db: SloRecordsDb<'_>,
        project_id: Uuid,
        closing: &[(SloOutput, &str)],
        left: &StepsLeft,
    ) {
        let Self { slo_id, kind, id } = self;
        let resolved = resolve_open_source_records(db, kind, project_id, slo_id, id, closing).await;
        let forgotten = clear_open_output_state(db, kind, id, &resolved.closed).await;
        for error in [resolved.first_error, forgotten.err()]
            .into_iter()
            .flatten()
        {
            tracing::error!(
                project_id = %project_id,
                "What {} {id} of SLO {slo_id} had open could not all be closed: {error}",
                kind.noun()
            );
            left.leave();
        }
    }
}

/// Rules and tiers that one change has raise nothing more, or less, as its job is told.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LeftOpen {
    project_id: Uuid,
    changed_at: DateTime<Utc>,
    sources: Vec<Source>,
}

/// What a write of SLOs, rules or tiers leaves open, by the row that it writes: what its hooks
/// carry from before it to after it.
#[derive(Debug)]
pub(super) struct LeftByWrite {
    closing: Closing,
    rows: Vec<(Uuid, LeftOpen, JobWithRecord)>,
}

impl LeftByWrite {
    /// Nothing yet; what each row leaves open is `closing`.
    pub(super) fn new(closing: Closing) -> Self {
        Self {
            closing,
            rows: Vec::new(),
        }
    }

    /// Says that writing `row` leaves open what `sources` have, of `project_id`: answers with the
    /// job to queue with that row, if it can be anything.
    pub(super) fn add(
        &mut self,
        row: Uuid,
        project_id: Uuid,
        sources: Vec<Source>,
    ) -> Option<JobWithRecord> {
        if self.closing.is_empty() || sources.is_empty() {
            return None;
        }
        let left = LeftOpen {
            project_id,
            changed_at: Utc::now(),
            sources,
        };
        let job = job_of_change(CLOSE_LEFT_OPEN_JOB, &left);
        self.rows.push((row, left, job.clone()));
        Some(job)
    }

    /// Closes what the rows left open that were `written`. Never fails the write, which has landed:
    /// what cannot be closed is left to the row's job, and costs the others nothing.
    pub(super) async fn close(self, service: &PgService, pool: &PgPool, written: &[Uuid]) {
        let db = SloRecordsDb {
            service,
            pool,
            not_resolved_since: None,
        };
        for (row, open, job) in &self.rows {
            if !written.contains(row) {
                continue;
            }
            let left = StepsLeft::default();
            for source in &open.sources {
                source
                    .close(db, open.project_id, &self.closing, &left)
                    .await;
            }
            settle(pool, job, &left).await;
        }
    }
}

#[derive(Debug)]
struct CloseLeftOpen {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for CloseLeftOpen {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let open = LeftOpen::deserialize(&ctx.payload["data"])
            .map_err(|error| HandlerError::Failed(error.to_string()))?;
        let db = SloRecordsDb {
            service: &self.deps.service,
            pool: &self.deps.pool,
            // What somebody opened again since the change is left to them.
            not_resolved_since: Some(open.changed_at),
        };
        let left = StepsLeft::default();
        for source in &open.sources {
            source.close_unraised(db, open.project_id, &left).await;
        }
        if left.are_any() {
            return Err(HandlerError::Failed(
                "Not all that an SLO had left open could be closed: the log says why.".to_string(),
            ));
        }
        let count = open.sources.len();
        Ok(JobExecutionResult {
            records_processed: count as u64,
            summary: format!(
                "Closed what {count} burn rate rule(s) and policy tier(s) had left open."
            ),
        })
    }
}

/// Queues, once after an upgrade, the closing of what the rules and tiers of SLOs have open that do
/// not raise it: servers before closed it once, right after the change, and never again when the
/// database did not answer then. What somebody resolved and opened again since is left to them.
/// Answers how many projects have anything of an SLO open.
pub async fn queue_what_was_left_open(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let mut open: BTreeMap<Uuid, BTreeSet<Source>> = BTreeMap::new();
    for output in SloOutput::BOTH {
        for (project_id, fingerprint) in open_slo_series(pool, output).await? {
            let source = Source::of_fingerprint(&fingerprint);
            open.entry(project_id).or_default().extend(source);
        }
    }
    let mut transaction = pool.begin().await?;
    for (project_id, sources) in &open {
        let left = LeftOpen {
            project_id: *project_id,
            changed_at: DateTime::UNIX_EPOCH,
            sources: sources.iter().copied().collect(),
        };
        let job = job_of_change(CLOSE_LEFT_OPEN_JOB, &left);
        job.queue_on(&mut transaction).await?;
    }
    transaction.commit().await?;
    Ok(open.len())
}

/// Puts the job on the worker's executors.
pub(crate) fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor = CloseLeftOpen { deps: deps.clone() };
    registry.register_job(CLOSE_LEFT_OPEN_JOB, Arc::new(executor));
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
}
