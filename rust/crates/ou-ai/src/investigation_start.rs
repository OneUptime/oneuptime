//! How an incident's or an alert's investigation starts by itself (Node's
//! `investigateNewIncident` and `investigateNewAlert`, `InvestigationQueue.enqueue`,
//! `InvestigationRuleWait` and `InvestigationLimitCatchUp`, #14466).
//!
//! - When the record is created: what stops OneUptime AI for the project is asked first, then
//!   the AI rules that investigate, the minimum severity and the cooldown. The first that says
//!   no is kept on the record, where its AI card shows why.
//! - A rule may make it wait, to see whether it is still open then. [`end_rule_waits`] ends the
//!   waits that are over and asks the same checks again; [`follow_changed_record`] follows a
//!   change of the record that changes its wait.
//! - What the project's daily limit kept from starting is caught up on once the limit no
//!   longer holds ([`catch_up_after_daily_limit`]).

use ou_runtime::job_failures::one_failed;
use std::future::Future;

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::ai_rules::{
    investigation_rules, investigation_scope, picked_llm_provider_id, InvestigationScope,
    RuleEntity, RuleSubject,
};
use crate::incident_follow_up::{is_due, OpenedAlert};
use crate::investigation_coverage::{cover_or_enqueue, Coverage, COVERED_BY_INVESTIGATION};
use crate::investigation_report::{
    investigation_wait_minutes, not_started_reason, NotStartedDetails, ReasonSource,
};
use crate::run_queue::{
    send_to_workers, QueuedAiRun, QueueingSkip, INSUFFICIENT_AI_BALANCE,
    PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING,
};
use crate::service::ProjectLlm;

/// The longest cooldown of a monitor, in minutes (`AIWorkloadLimits`): a day.
const MAX_COOLDOWN_MINUTES: i64 = 24 * 60;
/// How many waits of one kind of record a run of the job ends (`RULE_WAIT_BATCH_SIZE`).
const RULE_WAIT_BATCH_SIZE: i64 = 50;
/// How long ago a project's daily limit may have been reached for its skipped records to be
/// looked for (`LIMIT_CATCH_UP_PROJECT_LOOKBACK_HOURS`).
const CATCH_UP_PROJECT_LOOKBACK_HOURS: i64 = 48;
/// How old a skipped record may be to be caught up on (`LIMIT_CATCH_UP_WINDOW_HOURS`).
const CATCH_UP_WINDOW_HOURS: i64 = 24;
/// How many skipped records of one kind a run of the job takes (`LIMIT_CATCH_UP_BATCH_SIZE`).
const CATCH_UP_BATCH_SIZE: i64 = 10;

/// Why a record is not investigated when only a failure kept it from being: its checks could not
/// be made, or its investigation not be queued.
const ELIGIBILITY_CHECK_FAILED: &str = "eligibility_check_failed";
const ENQUEUE_FAILED: &str = "enqueue_failed";

const ENTITIES: [RuleEntity; 2] = [RuleEntity::Incident, RuleEntity::Alert];

/// What became of a record's automatic investigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvestigationTriggerOutcome {
    /// It is queued.
    Queued {
        /// Its run.
        run_id: Uuid,
    },
    /// It joined the investigation of another alert that waits or runs already.
    Covered {
        /// That alert's run.
        covering_run_id: Uuid,
        /// That alert.
        covering_alert_id: Uuid,
    },
    /// An AI rule makes it wait until then, to see whether the record is still open.
    Waiting {
        /// When the wait ends.
        wait_until: DateTime<Utc>,
    },
    /// It does not start, and the record says why.
    Skipped {
        /// Why, as a code (`InvestigationNotStartedCode`).
        code: String,
        /// Why, in words.
        reason: String,
    },
    /// The record has an investigation already.
    AlreadyInvestigated,
}

impl InvestigationTriggerOutcome {
    /// Whether an investigation of it was queued: its own, or the one it joined.
    pub const fn is_queued(&self) -> bool {
        matches!(self, Self::Queued { .. } | Self::Covered { .. })
    }

    /// Whether it does not start because it could not be queued: another try may do it.
    pub fn could_not_be_queued(&self) -> bool {
        matches!(self, Self::Skipped { code, .. } if code == ENQUEUE_FAILED)
    }
}

/// What the checks before an investigation ask.
#[derive(Debug, Clone, Copy)]
pub struct InvestigationStarter<'s> {
    /// The projects' records.
    pub pool: &'s PgPool,
    /// The projects' AI service; `None` while the server has none to ask.
    pub project_llm: Option<&'s dyn ProjectLlm>,
    /// The products switched off on this server.
    pub server_products: Option<&'s ServerProducts>,
}

/// The project's settings a start depends on.
struct ProjectSettings {
    is_ai_on: bool,
    is_automatic: bool,
    minimum_severity_name: Option<String>,
    minimum_severity_order: Option<i32>,
    cooldown_minutes: i64,
}

/// The record, as the checks read it.
struct NewRecord {
    created_at: DateTime<Utc>,
    is_resolved: bool,
    severity_name: Option<String>,
    severity_order: Option<i32>,
    monitor_ids: Vec<Uuid>,
}

/// What keeps a record from being investigated.
struct Stopped {
    code: &'static str,
    details: NotStartedDetails,
}

impl Stopped {
    fn by(code: &'static str) -> Self {
        Self {
            code,
            details: NotStartedDetails::default(),
        }
    }
}

/// When a run may be added for the record, decided under its lock (`admitInsideSubjectLock`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    /// While none of its investigations is queued or running (Try again).
    NoLiveRun,
    /// While it has no investigation at all.
    NoRunAtAll,
    /// While the alert has the incident checked again, which its run says it is for.
    AgainFor(OpenedAlert),
}

/// The run to queue (`AIInvestigationQueue.enqueue`'s data).
#[derive(Debug, Clone, Copy)]
pub(crate) struct InvestigationToQueue {
    pub(crate) project_id: Uuid,
    pub(crate) entity: RuleEntity,
    pub(crate) subject_id: Uuid,
    /// The LLM provider the record's investigation rules pick.
    pub(crate) llm_provider_id: Option<Uuid>,
    /// The record's first monitor, which a cooldown counts the run for.
    pub(crate) monitor_id: Option<Uuid>,
    /// How long a rule made it wait, in minutes: the rules that fix it did not wait for it.
    pub(crate) rule_wait_minutes: Option<i64>,
    pub(crate) admission: Admission,
}

/// The column of `AIRun` that names the record a run investigates.
const fn run_column(entity: RuleEntity) -> &'static str {
    match entity {
        RuleEntity::Incident => r#""triggeredByIncidentId""#,
        RuleEntity::Alert => r#""triggeredByAlertId""#,
    }
}

/// `"incident"` or `"alert"`, as the reasons name a record.
const fn kind_of(entity: RuleEntity) -> &'static str {
    match entity {
        RuleEntity::Incident => "incident",
        RuleEntity::Alert => "alert",
    }
}

/// `AIWorkloadLimits.getCooldownInMinutes`: whole minutes, at most a day, 0 for none.
fn cooldown_minutes(stored: Option<f64>) -> i64 {
    match stored.filter(|minutes| minutes.is_finite() && *minutes > 0.0) {
        Some(minutes) if minutes >= MAX_COOLDOWN_MINUTES as f64 => MAX_COOLDOWN_MINUTES,
        Some(minutes) => minutes.floor() as i64,
        None => 0,
    }
}

impl ProjectSettings {
    async fn load(
        pool: &PgPool,
        project_id: Uuid,
        entity: RuleEntity,
    ) -> Result<Option<Self>, sqlx::Error> {
        let (kind, severity_column, cooldown_column) = match entity {
            RuleEntity::Incident => (
                "Incident",
                "incidentInvestigationMinimumSeverityId",
                "incidentInvestigationDedupeWindowMinutes",
            ),
            RuleEntity::Alert => (
                "Alert",
                "alertInvestigationMinimumSeverityId",
                "alertInvestigationDedupeWindowMinutes",
            ),
        };
        let sql = format!(
            r#"SELECT COALESCE(p."enableAi", TRUE) AS "isAiOn",
                      COALESCE(p."enableAutomatic{kind}Investigation", FALSE) AS "isAutomatic",
                      p."{cooldown_column}"::float8 AS "cooldown",
                      s."name" AS "severityName", s."order"::int4 AS "severityOrder"
                 FROM "Project" p
                 LEFT JOIN "{kind}Severity" s
                   ON s."_id" = p."{severity_column}" AND s."deletedAt" IS NULL
                WHERE p."_id" = $1 AND p."deletedAt" IS NULL"#
        );
        sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .fetch_optional(pool)
            .await?
            .map(|row| {
                Ok(Self {
                    is_ai_on: row.try_get("isAiOn")?,
                    is_automatic: row.try_get("isAutomatic")?,
                    minimum_severity_name: row.try_get("severityName")?,
                    minimum_severity_order: row.try_get("severityOrder")?,
                    cooldown_minutes: cooldown_minutes(row.try_get("cooldown")?),
                })
            })
            .transpose()
    }
}

impl NewRecord {
    async fn load(
        pool: &PgPool,
        project_id: Uuid,
        entity: RuleEntity,
        id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let kind = entity.name();
        let (severity_column, monitors) = match entity {
            RuleEntity::Incident => (
                "incidentSeverityId",
                r#"ARRAY(SELECT "monitorId" FROM "IncidentMonitor"
                          WHERE "incidentId" = r."_id" ORDER BY "monitorId")"#,
            ),
            RuleEntity::Alert => (
                "alertSeverityId",
                r#"array_remove(ARRAY[r."monitorId"], NULL)"#,
            ),
        };
        let sql = format!(
            r#"SELECT r."createdAt", COALESCE(state."isResolvedState", FALSE) AS "isResolved",
                      severity."name" AS "severityName", severity."order"::int4 AS "severityOrder",
                      {monitors} AS "monitorIds"
                 FROM "{kind}" r
                 LEFT JOIN "{kind}State" state ON state."_id" = r."current{kind}StateId"
                 LEFT JOIN "{kind}Severity" severity ON severity."_id" = r."{severity_column}"
                WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#
        );
        sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?
            .map(|row| {
                Ok(Self {
                    created_at: row.try_get("createdAt")?,
                    is_resolved: row.try_get("isResolved")?,
                    severity_name: row.try_get("severityName")?,
                    severity_order: row.try_get("severityOrder")?,
                    monitor_ids: row.try_get("monitorIds")?,
                })
            })
            .transpose()
    }
}

/// Takes back what a new record says of an investigation that only a failure kept from starting.
/// It is tried again, and the record says what comes of that instead.
///
/// # Errors
///
/// When the record could not be written.
pub async fn take_back_failed_start(
    pool: &PgPool,
    entity: RuleEntity,
    subject_id: Uuid,
) -> Result<(), String> {
    let sql = format!(
        r#"UPDATE "{}" SET "aiInvestigationDecision" = NULL
            WHERE "_id" = $1 AND "aiInvestigationDecision"->>'code' = ANY($2)"#,
        entity.name()
    );
    sqlx::query(AssertSqlSafe(sql.as_str()))
        .bind(subject_id)
        .bind(vec![ELIGIBILITY_CHECK_FAILED, ENQUEUE_FAILED])
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|error| format!("could not take back why the record is not investigated: {error}"))
}

/// Starts, waits with or leaves out the investigation of a record that was just created
/// ([`InvestigationStarter::investigate_new`]).
pub async fn trigger_investigation_on_create(
    pool: &PgPool,
    project_llm: Option<&dyn ProjectLlm>,
    project_id: Uuid,
    subject_kind: &str,
    subject_id: Uuid,
) -> Result<InvestigationTriggerOutcome, String> {
    let entity = RuleEntity::of_kind(subject_kind)
        .ok_or_else(|| format!("{subject_kind} is neither an incident nor an alert."))?;
    InvestigationStarter {
        pool,
        project_llm,
        server_products: None,
    }
    .investigate_new(project_id, entity, subject_id, None)
    .await
}

impl InvestigationStarter<'_> {
    /// Starts the record's investigation unless something says no, or an AI rule says not yet
    /// (`investigateNewIncident`, `investigateNewAlert`). `after_wait_minutes` is the wait that
    /// just ended, for a record a rule made wait: what stops it now is recorded as decided
    /// then. `Err` is a record whose checks could not be made, which says so too.
    pub async fn investigate_new(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        subject_id: Uuid,
        after_wait_minutes: Option<i64>,
    ) -> Result<InvestigationTriggerOutcome, String> {
        let after_wait_minutes = after_wait_minutes.filter(|minutes| *minutes > 0);
        match self
            .start(project_id, entity, subject_id, after_wait_minutes)
            .await
        {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                let details = NotStartedDetails {
                    wait_minutes: after_wait_minutes,
                    ..NotStartedDetails::default()
                };
                self.skip(entity, subject_id, ELIGIBILITY_CHECK_FAILED, &details)
                    .await;
                Err(error)
            }
        }
    }

    async fn start(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        subject_id: Uuid,
        after_wait_minutes: Option<i64>,
    ) -> Result<InvestigationTriggerOutcome, String> {
        let pool = self.pool;
        let settings = self.settings(project_id, entity).await?;
        let record = self.record(project_id, entity, subject_id).await?;
        let stopped = match self
            .disabled(project_id, entity, subject_id, &settings)
            .await?
        {
            Some(code) => Err(Stopped::by(code)),
            None if record.is_resolved => Err(Stopped::by(if after_wait_minutes.is_some() {
                "resolved_before_investigation"
            } else {
                "created_resolved"
            })),
            None => {
                self.gate(project_id, entity, subject_id, &settings, &record)
                    .await?
            }
        };
        let details = NotStartedDetails {
            wait_minutes: after_wait_minutes,
            ..NotStartedDetails::default()
        };
        let scope = match stopped {
            Ok(scope) => scope,
            Err(stopped) => {
                let details = NotStartedDetails {
                    wait_minutes: after_wait_minutes,
                    ..stopped.details
                };
                return Ok(self.skip(entity, subject_id, stopped.code, &details).await);
            }
        };

        // Every investigation rule it matches waits: until the shortest wait has passed since
        // it was created, unless that time has come already. A wait that cannot be written is
        // no reason never to investigate it.
        let wait_minutes = i64::from(scope.wait_minutes);
        let wait_until = record.created_at + Duration::minutes(wait_minutes);
        let is_wait_over = wait_minutes > 0 && wait_until <= Utc::now();
        if wait_minutes > 0
            && !is_wait_over
            && set_wait(pool, project_id, entity, subject_id, None, Some(wait_until)).await
        {
            return Ok(InvestigationTriggerOutcome::Waiting { wait_until });
        }

        self.enqueue(
            InvestigationToQueue {
                project_id,
                entity,
                subject_id,
                llm_provider_id: scope.llm_provider_id,
                monitor_id: record.monitor_ids.first().copied(),
                rule_wait_minutes: after_wait_minutes
                    .or_else(|| is_wait_over.then_some(wait_minutes)),
                admission: Admission::NoRunAtAll,
            },
            &details,
        )
        .await
    }

    /// Why a record without an investigation, and without a reason kept on it, would not be
    /// investigated now (`getNotStartedReason`): the first of the same checks that says no, or
    /// that none does.
    pub(crate) async fn current_reason(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        subject_id: Uuid,
    ) -> Result<Value, String> {
        let settings = self.settings(project_id, entity).await?;
        let stopped = match self
            .disabled(project_id, entity, subject_id, &settings)
            .await?
        {
            Some(code) => Some(Stopped::by(code)),
            None => {
                let record = self.record(project_id, entity, subject_id).await?;
                self.gate(project_id, entity, subject_id, &settings, &record)
                    .await?
                    .err()
            }
        };
        let stopped = match stopped {
            Some(stopped) => stopped,
            None => match self.cost_gate(project_id, entity, subject_id).await {
                Some(skip) => Stopped {
                    code: skip.code,
                    details: NotStartedDetails {
                        budget: skip.budget,
                        ..NotStartedDetails::default()
                    },
                },
                None => Stopped::by("no_run_recorded"),
            },
        };
        Ok(not_started_reason(
            stopped.code,
            kind_of(entity),
            ReasonSource::CurrentConfiguration,
            Utc::now(),
            &stopped.details,
        ))
    }

    async fn settings(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
    ) -> Result<ProjectSettings, String> {
        ProjectSettings::load(self.pool, project_id, entity)
            .await
            .map_err(|error| format!("could not read the project's AI settings: {error}"))?
            .ok_or_else(|| "Project not found.".to_string())
    }

    async fn record(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        subject_id: Uuid,
    ) -> Result<NewRecord, String> {
        NewRecord::load(self.pool, project_id, entity, subject_id)
            .await
            .map_err(|error| format!("could not read the {}: {error}", kind_of(entity)))?
            .ok_or_else(|| format!("{} not found.", entity.name()))
    }

    /// What of the record's own keeps it from being investigated (`shouldInvestigateIncident`,
    /// `shouldInvestigateAlert`): the AI rules, the minimum severity, the monitors' cooldown.
    /// `Ok(Ok)` is what the rules say of one that may.
    async fn gate(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        subject_id: Uuid,
        settings: &ProjectSettings,
        record: &NewRecord,
    ) -> Result<Result<InvestigationScope, Stopped>, String> {
        let scope = scope_of(self.pool, project_id, entity, subject_id).await?;
        if !scope.is_in_scope {
            return Ok(Err(Stopped {
                code: "no_investigation_rule_matched",
                details: NotStartedDetails {
                    rules_checked: Some(scope.rules_checked),
                    ..NotStartedDetails::default()
                },
            }));
        }
        // Only a severity known to be lower is left out: a lower order is a higher severity.
        let orders = (settings.minimum_severity_order, record.severity_order);
        if matches!(orders, (Some(floor), Some(order)) if order > floor) {
            return Ok(Err(Stopped {
                code: "severity_below_threshold",
                details: NotStartedDetails {
                    severity_name: record.severity_name.clone(),
                    minimum_severity_name: settings.minimum_severity_name.clone(),
                    ..NotStartedDetails::default()
                },
            }));
        }
        if self
            .is_cooling_down(project_id, entity, record, settings.cooldown_minutes)
            .await?
        {
            return Ok(Err(Stopped {
                code: "monitor_cooldown",
                details: NotStartedDetails {
                    cooldown_window_minutes: Some(settings.cooldown_minutes),
                    ..NotStartedDetails::default()
                },
            }));
        }
        Ok(Ok(scope))
    }

    /// What would only wait for a budget used up today (`InvestigationQueue.enqueue`).
    pub(crate) async fn cost_gate(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        subject_id: Uuid,
    ) -> Option<QueueingSkip> {
        let (incident_id, alert_id) = match entity {
            RuleEntity::Incident => (Some(subject_id), None),
            RuleEntity::Alert => (None, Some(subject_id)),
        };
        self.project_llm?
            .queueing_must_skip(project_id, incident_id, alert_id)
            .await
    }

    /// What stops OneUptime AI for the record's project now, if anything does.
    pub(crate) async fn disabled_code(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        subject_id: Uuid,
    ) -> Result<Option<&'static str>, String> {
        let settings = self.settings(project_id, entity).await?;
        self.disabled(project_id, entity, subject_id, &settings)
            .await
    }

    /// Queues the run past the queue's cost gates: what would only wait for a budget used up
    /// today is not queued, and the record says why.
    async fn enqueue(
        &self,
        run: InvestigationToQueue,
        details: &NotStartedDetails,
    ) -> Result<InvestigationTriggerOutcome, String> {
        let product = match run.entity {
            RuleEntity::Incident => ProductKey::Incidents,
            RuleEntity::Alert => ProductKey::Alerts,
        };
        // Nothing new starts on a product switched off on the server. The record is left as it
        // is: whoever turns the product off knows why.
        if let Some(products) = self.server_products {
            if products
                .first_off_of_server_work(&[product])
                .await
                .is_some()
            {
                return Ok(InvestigationTriggerOutcome::Skipped {
                    code: "product_off".to_string(),
                    reason: format!("{} is switched off on this server.", product.title()),
                });
            }
        }
        let gate = self.cost_gate(run.project_id, run.entity, run.subject_id);
        // An alert joins the investigation of its signal, or of its storm, that waits or runs
        // already. Not after a rule's wait: the rules that fix it did not wait for one.
        let queued = if run.entity == RuleEntity::Alert && run.rule_wait_minutes.unwrap_or(0) <= 0 {
            cover_or_enqueue(self.pool, run, gate).await
        } else {
            match gate.await {
                Some(skip) => Ok(Coverage::Refused(skip)),
                None => enqueue_investigation(self.pool, run)
                    .await
                    .map(Coverage::Own),
            }
        };
        match queued {
            Ok(Coverage::By(by)) => {
                let details = NotStartedDetails {
                    covering_alert_number: by.alert_number,
                    ..details.clone()
                };
                self.skip(
                    run.entity,
                    run.subject_id,
                    COVERED_BY_INVESTIGATION,
                    &details,
                )
                .await;
                Ok(InvestigationTriggerOutcome::Covered {
                    covering_run_id: by.run_id,
                    covering_alert_id: by.alert_id,
                })
            }
            Ok(Coverage::Refused(skip)) => {
                let details = NotStartedDetails {
                    budget: skip.budget,
                    ..details.clone()
                };
                Ok(self
                    .skip(run.entity, run.subject_id, skip.code, &details)
                    .await)
            }
            Ok(Coverage::Own(Some(run_id))) => Ok(InvestigationTriggerOutcome::Queued { run_id }),
            Ok(Coverage::Own(None)) => Ok(InvestigationTriggerOutcome::AlreadyInvestigated),
            Err(error) => {
                tracing::error!(subject_id = %run.subject_id, "AI: failed to enqueue an investigation: {error}");
                Ok(self
                    .skip(run.entity, run.subject_id, ENQUEUE_FAILED, details)
                    .await)
            }
        }
    }

    /// Queues the second look at an incident (`incident_follow_up`), under the switches and limits
    /// of a first one: its run, if none of them stops it. The incident, which was investigated,
    /// says nothing of one that was.
    pub(crate) async fn enqueue_second_look(
        &self,
        run: InvestigationToQueue,
    ) -> Result<Option<Uuid>, String> {
        let settings = self.settings(run.project_id, run.entity).await?;
        let picked = std::future::ready(run.llm_provider_id);
        let stopped_by = match self.disabled_on(run.project_id, &settings, picked).await? {
            Some(code) => Some(code),
            None => {
                let gate = self.cost_gate(run.project_id, run.entity, run.subject_id);
                gate.await.map(|skip| skip.code)
            }
        };
        if let Some(code) = stopped_by {
            tracing::debug!(subject_id = %run.subject_id, "AI: not checking an incident again: {code}");
            return Ok(None);
        }
        enqueue_investigation(self.pool, run).await
    }

    /// What stops OneUptime AI for the project, if anything does
    /// (`getDisabledReasonForSubject`): its switches, then no provider or no AI credits - for
    /// the project's own provider, and for the one the record's rules pick - and its daily
    /// limits.
    async fn disabled(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        subject_id: Uuid,
        settings: &ProjectSettings,
    ) -> Result<Option<&'static str>, String> {
        let picked = picked_llm_provider_id(self.pool, project_id, entity, subject_id);
        self.disabled_on(project_id, settings, picked).await
    }

    /// [`Self::disabled`], of an investigation on the LLM provider `picked`, when there is one.
    async fn disabled_on(
        &self,
        project_id: Uuid,
        settings: &ProjectSettings,
        picked: impl Future<Output = Option<Uuid>> + Send,
    ) -> Result<Option<&'static str>, String> {
        if !settings.is_ai_on {
            return Ok(Some("ai_disabled"));
        }
        if !settings.is_automatic {
            return Ok(Some("automatic_investigation_disabled"));
        }
        let Some(project_llm) = self.project_llm else {
            return Ok(None);
        };
        let blocker = |provider: Option<Uuid>| async move {
            project_llm
                .automatic_work_blocker(project_id, provider)
                .await
                .map_err(|error| format!("could not read what stops OneUptime AI: {error}"))
        };
        let code = blocker(None).await?;
        if !matches!(code, Some(PROVIDER_MISSING | INSUFFICIENT_AI_BALANCE)) {
            return Ok(code);
        }
        match picked.await {
            None => Ok(code),
            Some(picked) => blocker(Some(picked)).await,
        }
    }

    /// Whether one of the record's monitors had an investigation of this kind of record within
    /// the project's cooldown.
    async fn is_cooling_down(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        record: &NewRecord,
        cooldown_minutes: i64,
    ) -> Result<bool, String> {
        if cooldown_minutes == 0 || record.monitor_ids.is_empty() {
            return Ok(false);
        }
        let other = match entity {
            RuleEntity::Incident => run_column(RuleEntity::Alert),
            RuleEntity::Alert => run_column(RuleEntity::Incident),
        };
        let sql = format!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "AIRun"
                    WHERE "projectId" = $1 AND "monitorId" = ANY($2)
                      AND "runType" = 'Investigation' AND "createdAt" > $3
                      AND {} IS NOT NULL AND {other} IS NULL AND "deletedAt" IS NULL
                      AND NOT ("status" IN ('Error', 'Cancelled') AND "nextAttemptAt" IS NULL))"#,
            run_column(entity)
        );
        sqlx::query_scalar(AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(&record.monitor_ids)
            .bind(Utc::now() - Duration::minutes(cooldown_minutes))
            .fetch_one(self.pool)
            .await
            .map_err(|error| format!("could not read the monitors' last investigations: {error}"))
    }

    /// Keeps why the record is not investigated on it (`InvestigationEligibility.recordSkipped`):
    /// never over the first decision, and without touching when the record was last updated.
    async fn skip(
        &self,
        entity: RuleEntity,
        subject_id: Uuid,
        code: &str,
        details: &NotStartedDetails,
    ) -> InvestigationTriggerOutcome {
        let decision = not_started_reason(
            code,
            kind_of(entity),
            ReasonSource::Recorded,
            Utc::now(),
            details,
        );
        let sql = format!(
            r#"UPDATE "{}" SET "aiInvestigationDecision" = $1
                WHERE "_id" = $2 AND "aiInvestigationDecision" IS NULL AND "deletedAt" IS NULL"#,
            entity.name()
        );
        if let Err(error) = sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(&decision)
            .bind(subject_id)
            .execute(self.pool)
            .await
        {
            tracing::error!(%subject_id, "AI: could not record why a record is not investigated: {error}");
        }
        InvestigationTriggerOutcome::Skipped {
            code: code.to_string(),
            reason: decision
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        }
    }
}

/// What the AI rules that investigate say of the record. Investigating only reads, so rules
/// that cannot be read leave it in scope.
async fn scope_of(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    subject_id: Uuid,
) -> Result<InvestigationScope, String> {
    let read = async {
        let rules = investigation_rules(pool, project_id, entity).await?;
        let subject = RuleSubject::load(pool, project_id, entity, subject_id).await?;
        Ok::<_, sqlx::Error>(subject.map(|subject| investigation_scope(&rules, &subject)))
    };
    match read.await {
        Ok(Some(scope)) => Ok(scope),
        Ok(None) => Err(format!("{} not found.", entity.name())),
        Err(error) => {
            tracing::error!(%project_id, "AI: could not read the AI rules that investigate; investigating as if there were none: {error}");
            Ok(InvestigationScope::without_rules())
        }
    }
}

/// Whether the record has an investigation of its own (`hasInvestigationRun`).
pub(crate) async fn has_investigation_run(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    subject_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let sql = format!(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIRun"
                WHERE "projectId" = $1 AND "runType" = 'Investigation' AND {} = $2
                  AND "deletedAt" IS NULL)"#,
        run_column(entity)
    );
    sqlx::query_scalar(AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(subject_id)
        .fetch_one(pool)
        .await
}

/// The record's first monitor (`InvestigationRuleWait.getFirstMonitorId`).
pub(crate) async fn first_monitor_id(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    subject_id: Uuid,
) -> Option<Uuid> {
    let record = NewRecord::load(pool, project_id, entity, subject_id).await;
    record.ok().flatten()?.monitor_ids.first().copied()
}

/// Moves the time a record waits until, only while it is `expected` (`compareAndSetWait`).
/// Whether this call moved it.
pub(crate) async fn set_wait(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    subject_id: Uuid,
    expected: Option<DateTime<Utc>>,
    next: Option<DateTime<Utc>>,
) -> bool {
    let sql = format!(
        r#"UPDATE "{}" SET "aiInvestigationWaitUntil" = $4
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
              AND "aiInvestigationWaitUntil" IS NOT DISTINCT FROM $3"#,
        entity.name()
    );
    match sqlx::query(AssertSqlSafe(sql.as_str()))
        .bind(subject_id)
        .bind(project_id)
        .bind(expected)
        .bind(next)
        .execute(pool)
        .await
    {
        Ok(done) => done.rows_affected() > 0,
        Err(error) => {
            tracing::error!(%subject_id, "AI: could not move the investigation wait of a record: {error}");
            false
        }
    }
}

/// Queues an investigation of the record (`AIInvestigationQueue.enqueue`): a `Queued` run,
/// added under the record's lock, and the job the queue's workers claim it from under their
/// own gates. `None` when the lock's check did not admit it.
pub(crate) async fn enqueue_investigation(
    pool: &PgPool,
    run: InvestigationToQueue,
) -> Result<Option<Uuid>, String> {
    let tx = pool
        .begin()
        .await
        .map_err(|err| format!("could not start the run's transaction: {err}"))?;
    add_run(tx, pool, run).await
}

/// Adds the run in `tx`, whose locks last until others can find it, and queues its job
/// ([`enqueue_investigation`]).
pub(crate) async fn add_run(
    mut tx: Transaction<'static, Postgres>,
    pool: &PgPool,
    run: InvestigationToQueue,
) -> Result<Option<Uuid>, String> {
    let InvestigationToQueue {
        project_id,
        entity,
        subject_id,
        llm_provider_id,
        monitor_id,
        rule_wait_minutes,
        admission,
    } = run;
    // The lock every start of the record's investigation takes, so no two start at once.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("ai-investigation:{}:{subject_id}", kind_of(entity)))
        .execute(&mut *tx)
        .await
        .map_err(|err| format!("could not lock the record: {err}"))?;
    let (status_filter, second_look_for) = match admission {
        Admission::NoLiveRun => (
            r#"AND "status" NOT IN ('Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale')"#,
            None,
        ),
        Admission::NoRunAtAll => ("", None),
        Admission::AgainFor(alert) => ("", Some(alert)),
    };
    let is_admitted = if let Some(alert) = second_look_for {
        is_due(&mut *tx, project_id, subject_id, alert.at).await
    } else {
        let sql = format!(
            r#"SELECT NOT EXISTS (
                   SELECT 1 FROM "AIRun"
                    WHERE "projectId" = $1 AND "runType" = 'Investigation' AND {} = $2
                      AND "deletedAt" IS NULL {status_filter})"#,
            run_column(entity)
        );
        sqlx::query_scalar(AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(subject_id)
            .fetch_one(&mut *tx)
            .await
    };
    if !is_admitted.map_err(|err| format!("could not read the record's runs: {err}"))? {
        return Ok(None);
    }
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "attemptCount",
               "handedBackCount", "codeFixRecommendation", "triggeredByIncidentId",
               "triggeredByAlertId", "monitorId", "llmProviderId", "ruleWaitMinutes",
               "followUpForAlertId", "createdByActorType"
           )
           VALUES ($1, 1, $2, 'Investigation', 'Queued', 0, 0, 'NotRecommended',
                   $3, $4, $5, $6, $7, $8, 'System')"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind((entity == RuleEntity::Incident).then_some(subject_id))
    .bind((entity == RuleEntity::Alert).then_some(subject_id))
    .bind(monitor_id)
    .bind(llm_provider_id)
    .bind(rule_wait_minutes.and_then(|minutes| i32::try_from(minutes).ok()))
    .bind(second_look_for.map(|alert| alert.id))
    .execute(&mut *tx)
    .await
    .map_err(|err| format!("could not add the queued run: {err}"))?;
    tx.commit()
        .await
        .map_err(|err| format!("could not add the queued run: {err}"))?;

    // A free worker claims it within seconds. One that cannot be sent is sent again by the
    // queue's poller, which sends every run left queued.
    let run = QueuedAiRun {
        id: run_id,
        project_id,
        run_type: "Investigation".to_string(),
        incident_id: (entity == RuleEntity::Incident).then_some(subject_id),
        alert_id: (entity == RuleEntity::Alert).then_some(subject_id),
        ..QueuedAiRun::default()
    };
    if let Err(err) = send_to_workers(pool, &run).await {
        tracing::error!(%run_id, "AI: could not send a run to the workers; the poller sends it again: {err}");
    }
    Ok(Some(run_id))
}

/// A record that waits for its investigation.
struct Waiting {
    project_id: Uuid,
    subject_id: Uuid,
    created_at: DateTime<Utc>,
    wait_until: DateTime<Utc>,
}

/// Ends the waits that are over (`InvestigationRuleWait.run`): each record is taken off the
/// waiting list by one worker, and investigated if it is still open. How many were ended.
pub async fn end_rule_waits(starter: &InvestigationStarter<'_>) -> Result<u64, String> {
    let mut ended = 0;
    for entity in ENTITIES {
        let sql = format!(
            r#"SELECT "_id", "projectId", "createdAt", "aiInvestigationWaitUntil" FROM "{}"
                WHERE "aiInvestigationWaitUntil" <= now() AND "deletedAt" IS NULL
                ORDER BY "aiInvestigationWaitUntil" ASC, "_id" ASC LIMIT $1"#,
            entity.name()
        );
        let waits = sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(RULE_WAIT_BATCH_SIZE)
            .fetch_all(starter.pool)
            .await
            .map_err(|error| format!("could not read the waits that ended: {error}"))?;
        for row in waits {
            let wait = read_waiting(&row)
                .map_err(|error| format!("could not read a wait that ended: {error}"))?;
            if end_wait(starter, entity, &wait, None).await {
                ended += 1;
            }
        }
    }
    Ok(ended)
}

fn read_waiting(row: &sqlx::postgres::PgRow) -> Result<Waiting, sqlx::Error> {
    Ok(Waiting {
        project_id: row.try_get("projectId")?,
        subject_id: row.try_get("_id")?,
        created_at: row.try_get("createdAt")?,
        wait_until: row.try_get("aiInvestigationWaitUntil")?,
    })
}

/// Ends one wait (`onWaitEnded`); whether this call was the one to end it.
async fn end_wait(
    starter: &InvestigationStarter<'_>,
    entity: RuleEntity,
    wait: &Waiting,
    wait_minutes: Option<i64>,
) -> bool {
    let Waiting {
        project_id,
        subject_id,
        ..
    } = *wait;
    // A wait of less than half a minute is still one.
    let minutes = wait_minutes
        .filter(|minutes| *minutes > 0)
        .unwrap_or_else(|| investigation_wait_minutes(wait.created_at, wait.wait_until).max(1));
    if !set_wait(
        starter.pool,
        project_id,
        entity,
        subject_id,
        Some(wait.wait_until),
        None,
    )
    .await
    {
        return false;
    }
    let started = async {
        // Someone had it investigated meanwhile (Investigate now).
        if has_investigation_run(starter.pool, project_id, entity, subject_id)
            .await
            .map_err(|error| error.to_string())?
        {
            return Ok(InvestigationTriggerOutcome::AlreadyInvestigated);
        }
        starter
            .investigate_new(project_id, entity, subject_id, Some(minutes))
            .await
    };
    if let Err(error) = started.await {
        tracing::error!(%subject_id, "AI: could not end the investigation wait of a record: {error}");
    }
    true
}

/// Follows a change of what the rules match a waiting record on - its title, severity, labels
/// or monitors - with its wait (`onSubjectChanged`): it waits longer, or is investigated at
/// once when the wait it gets now is over or gone. A record that does not wait, or that no
/// rule matches any more, is left as it is: the checks at the wait's end decide.
pub async fn follow_changed_record(
    starter: &InvestigationStarter<'_>,
    project_id: Uuid,
    entity: RuleEntity,
    subject_id: Uuid,
) -> Result<(), String> {
    let sql = format!(
        r#"SELECT "_id", "projectId", "createdAt", "aiInvestigationWaitUntil" FROM "{}"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
              AND "aiInvestigationWaitUntil" IS NOT NULL"#,
        entity.name()
    );
    let Some(row) = sqlx::query(AssertSqlSafe(sql.as_str()))
        .bind(subject_id)
        .bind(project_id)
        .fetch_optional(starter.pool)
        .await
        .map_err(|error| format!("could not read the record's wait: {error}"))?
    else {
        return Ok(());
    };
    let wait = read_waiting(&row).map_err(|error| format!("could not read the wait: {error}"))?;
    let scope = scope_of(starter.pool, project_id, entity, subject_id).await?;
    if !scope.is_in_scope {
        return Ok(());
    }
    let minutes = i64::from(scope.wait_minutes);
    let wait_until = wait.created_at + Duration::minutes(minutes);
    if wait_until == wait.wait_until {
        return Ok(());
    }
    if wait_until > Utc::now() {
        set_wait(
            starter.pool,
            project_id,
            entity,
            subject_id,
            Some(wait.wait_until),
            Some(wait_until),
        )
        .await;
    } else {
        end_wait(starter, entity, &wait, Some(minutes)).await;
    }
    Ok(())
}

/// Investigates the open records of the last day that a project's daily AI limit kept from
/// being investigated, once the limit no longer holds (`InvestigationLimitCatchUp.run`): after
/// midnight UTC, or as soon as it is raised. A few at a time, and none while the kind's queue
/// has work waiting. How many investigations were queued.
pub async fn catch_up_after_daily_limit(starter: &InvestigationStarter<'_>) -> Result<u64, String> {
    let projects: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Project"
            WHERE "deletedAt" IS NULL
              AND ("aiDailyTokenLimitReachedAt" >= $1 OR "aiDailySpendLimitReachedAt" >= $1)
            ORDER BY "_id""#,
    )
    .bind(Utc::now() - Duration::hours(CATCH_UP_PROJECT_LOOKBACK_HOURS))
    .fetch_all(starter.pool)
    .await
    .map_err(|error| {
        format!("could not read the projects whose daily AI limit was reached: {error}")
    })?;
    let mut queued = 0;
    for project_id in projects {
        for entity in ENTITIES {
            match catch_up(starter, project_id, entity).await {
                Ok(CaughtUp { count, is_stopped }) => {
                    queued += count;
                    if is_stopped {
                        break;
                    }
                }
                Err(error) => {
                    tracing::error!(%project_id, "AI: could not catch up on the investigations a project skipped at its daily AI limit: {error}");
                    one_failed("projects", &error);
                }
            }
        }
    }
    Ok(queued)
}

/// What catching up on one kind of record came to.
#[derive(Debug, Clone, Copy, Default)]
struct CaughtUp {
    /// Investigations queued.
    count: u64,
    /// The project's limit holds still, or again.
    is_stopped: bool,
}

async fn catch_up(
    starter: &InvestigationStarter<'_>,
    project_id: Uuid,
    entity: RuleEntity,
) -> Result<CaughtUp, String> {
    let failed = |error: sqlx::Error| error.to_string();
    let pool = starter.pool;
    let kind = entity.name();
    let waiting = format!(
        r#"SELECT r."_id", r."aiInvestigationDecision"
             FROM "{kind}" r
             JOIN "{kind}State" state ON state."_id" = r."current{kind}StateId"
            WHERE r."projectId" = $1 AND r."createdAt" >= $2 AND r."deletedAt" IS NULL
              AND COALESCE(state."isResolvedState", FALSE) = FALSE
              AND r."aiInvestigationDecision" @> $3
            ORDER BY r."createdAt" DESC LIMIT $4"#
    );
    let waiting = sqlx::query(AssertSqlSafe(waiting.as_str()))
        .bind(project_id)
        .bind(Utc::now() - Duration::hours(CATCH_UP_WINDOW_HOURS))
        .bind(json!({ "code": PROJECT_DAILY_LIMIT_REACHED }))
        .bind(CATCH_UP_BATCH_SIZE)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
    let mut caught_up = CaughtUp::default();
    let Some(first) = waiting.first() else {
        return Ok(caught_up);
    };
    let first: Uuid = first.try_get("_id").map_err(failed)?;

    // Work already waiting in the kind's queue comes first.
    let is_busy = format!(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIRun"
                WHERE "projectId" = $1 AND "status" = 'Queued' AND "deletedAt" IS NULL
                  AND "runType" IN ('Investigation', 'RemediationPlan', 'RemediationExecution')
                  AND {} IS NOT NULL)"#,
        run_column(entity)
    );
    if sqlx::query_scalar(AssertSqlSafe(is_busy.as_str()))
        .bind(project_id)
        .fetch_one(pool)
        .await
        .map_err(failed)?
    {
        return Ok(caught_up);
    }
    // What still holds AI back holds these back too, without taking them off the list.
    if let Some(code) = starter.disabled_code(project_id, entity, first).await? {
        caught_up.is_stopped = code == PROJECT_DAILY_LIMIT_REACHED;
        return Ok(caught_up);
    }
    for row in waiting {
        let subject_id: Uuid = row.try_get("_id").map_err(failed)?;
        let decision: Value = row.try_get("aiInvestigationDecision").map_err(failed)?;
        // Asked again for each: the ones queued may have used the limit up.
        if let Some(skip) = starter.cost_gate(project_id, entity, subject_id).await {
            caught_up.is_stopped = skip.code == PROJECT_DAILY_LIMIT_REACHED;
            return Ok(caught_up);
        }
        let is_investigated = has_investigation_run(pool, project_id, entity, subject_id)
            .await
            .map_err(failed)?;
        let taken = format!(
            r#"UPDATE "{kind}" SET "aiInvestigationDecision" = NULL
                WHERE "_id" = $1 AND "aiInvestigationDecision" = $2"#
        );
        let taken = sqlx::query(AssertSqlSafe(taken.as_str()))
            .bind(subject_id)
            .bind(&decision)
            .execute(pool)
            .await
            .map_err(failed)?;
        // Investigated meanwhile, or another worker took it.
        if is_investigated || taken.rows_affected() == 0 {
            continue;
        }
        if starter
            .investigate_new(project_id, entity, subject_id, None)
            .await?
            .is_queued()
        {
            caught_up.count += 1;
        }
    }
    Ok(caught_up)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cooldown_is_whole_minutes_of_at_most_a_day() {
        for (stored, minutes) in [
            (None, 0),
            (Some(-5.0), 0),
            (Some(0.0), 0),
            (Some(f64::NAN), 0),
            (Some(30.9), 30),
            (Some(100_000.0), 1_440),
        ] {
            assert_eq!(cooldown_minutes(stored), minutes, "{stored:?}");
        }
    }
}

#[cfg(test)]
#[path = "investigation_start_tests.rs"]
mod coverage_tests;
