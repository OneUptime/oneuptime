//! Every-minute and on-demand Response Plan step-check runner and worker executor
//! (`SecurityCaseStepCheckRunner.ts`, `SecurityCaseStepChecks.ts`,
//! `SecurityCaseResponseNudge.ts`).

use crate::security_case_context::matches::build_case_matches;
use crate::security_case_notifications::{is_setup_test_grouping_key, step_regressed_job};
use crate::security_case_step_checks::checks::{get_step_check, get_step_checks};
use crate::security_case_step_checks::evidence::{LiveEvidenceDeps, LiveStepCheckEvidence};
use crate::security_case_step_checks::response_plan::{
    build_response_plan, get_step_value, is_security_case_ai_response_active,
    is_security_case_taken, read_playbook_runs, ResponsePlanAiInput, ResponsePlanInput,
    ResponsePlaybook, ResponseStep, ResponseStepCheck, ResponseTask, SecurityCaseStage,
};
use crate::security_case_step_checks::types::{
    get_case_next_step_check_at, read_step_check_evidence, settle_step_check,
    word_step_check_sentence_english_utc, SecurityCaseStepCheckEvidence,
    SecurityCaseStepCheckState, SettledStepCheck, StepCheck, StepCheckCase, StepCheckContext,
    StepCheckEvidence, StepCheckResult, StepCheckTarget,
};
use crate::security_case_values::{
    CaseValues, ACKNOWLEDGED_STATUS, CLOSED_STATUS, CONTAINED_STATUS,
};
use crate::security_data_hooks::common::{date_text, enqueue, table};
use crate::security_data_hooks::security_case::CONTAINED_BY_CHECKS_KEY;
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use crate::security_signals::entities::read_security_entities;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_config::should_block_private_addresses;
use ou_db_pg::{InteractionProps, RealtimeEvent, RealtimeEventEmitter, UpdateBy};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_http_kit::outbound_user_agent;
use ou_markdown::FeedMarkdown;
use ou_model_hooks::feed::RED_500;
use ou_security_connectors::transport::{ConnectorTransport, GuardedTransport};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

/// Every-minute scheduled sweep job (`SecurityCases:CheckResponseSteps`).
pub const CHECK_RESPONSE_STEPS_JOB: &str = "SecurityCases:CheckResponseSteps";
/// On-demand single-case step check job (`SecurityCases:CheckResponseStepsNow`).
pub const CHECK_RESPONSE_STEPS_NOW_JOB: &str = "SecurityCases:CheckResponseStepsNow";

/// Cases read per batch (`SECURITY_CASE_STEP_CHECK_BATCH_SIZE`).
pub const SECURITY_CASE_STEP_CHECK_BATCH_SIZE: i64 = 20;
/// Maximum batches per sweep (`SECURITY_CASE_STEP_CHECK_MAX_BATCHES`).
pub const SECURITY_CASE_STEP_CHECK_MAX_BATCHES: usize = 10;
/// Lease duration held while checking a case (`SECURITY_CASE_STEP_CHECK_LEASE_MINUTES`).
pub const SECURITY_CASE_STEP_CHECK_LEASE_MINUTES: i64 = 5;
/// Idle recheck cadence when a case has no checkable steps (`SECURITY_CASE_STEP_CHECK_IDLE_MINUTES`).
pub const SECURITY_CASE_STEP_CHECK_IDLE_MINUTES: i64 = 30;
/// Sweep time budget in milliseconds (`SECURITY_CASE_STEP_CHECK_RUN_BUDGET_MS`).
pub const SECURITY_CASE_STEP_CHECK_RUN_BUDGET_MS: u128 = 3 * 60 * 1000;

/// Active AI response states that receive nudges (`SECURITY_CASE_AI_ACTIVE_RESPONSE_STATES`).
const AI_ACTIVE_RESPONSE_STATES: [&str; 2] = ["Working", "WaitingForPeople"];
/// Timeline event type for step check regressions (`SecurityCaseFeedEventType.StepCheck`).
const FEED_EVENT_STEP_CHECK: &str = "StepCheck";

/// Outcome of one run over a single case (`StepCheckRunOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepCheckRunOutcome {
    /// True when this worker claimed the case's CAS lease.
    pub is_claimed: bool,
    /// Step keys whose check results were written in this run.
    pub checked_step_keys: Vec<String>,
    /// Step keys that newly regressed in this run.
    pub regressed_step_keys: Vec<String>,
    /// True when this run moved the case to `Contained`.
    pub is_contained: bool,
}

#[derive(Debug, Clone)]
struct CaseRecord {
    id: Uuid,
    project_id: Uuid,
    grouping_key: String,
    status_id: Option<Uuid>,
    entities: Option<Value>,
    mitre_tactics: Vec<String>,
    mitre_techniques: Vec<String>,
    assigned_to_user_id: Option<Uuid>,
    incident_id: Option<Uuid>,
    ai_suggested_playbook_id: Option<Uuid>,
    ai_triage_report: Option<String>,
    created_at: DateTime<Utc>,
    first_detected_at: Option<DateTime<Utc>>,
    last_detected_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
    next_step_check_at: Option<DateTime<Utc>>,
    ai_response_state: Option<String>,
    ai_took_case_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct ExistingStepCheckRow {
    id: Uuid,
    step_key: String,
    state: String,
    evidence: Option<Value>,
    checked_at: Option<DateTime<Utc>>,
    state_since: Option<DateTime<Utc>>,
    next_check_at: Option<DateTime<Utc>>,
}

/// Optional factory overriding live evidence readers (used in unit/integration tests).
pub type EvidenceFactory = Arc<dyn Fn(&StepCheckCase) -> Arc<dyn StepCheckEvidence> + Send + Sync>;

/// Runner executing Response Plan step checks across PostgreSQL, ClickHouse, Valkey, and connected
/// external security products (`SecurityCaseStepCheckRunner`).
pub struct SecurityCaseStepCheckRunner {
    evidence_deps: LiveEvidenceDeps,
    realtime: Option<Arc<dyn RealtimeEventEmitter>>,
    evidence_override: Option<EvidenceFactory>,
    checks_override: Option<Vec<Arc<dyn StepCheck>>>,
}

impl std::fmt::Debug for SecurityCaseStepCheckRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecurityCaseStepCheckRunner")
            .field("evidence_deps", &self.evidence_deps)
            .field("has_realtime", &self.realtime.is_some())
            .field("has_evidence_override", &self.evidence_override.is_some())
            .finish_non_exhaustive()
    }
}

impl SecurityCaseStepCheckRunner {
    /// Builds a runner from `ExecutorDeps`.
    pub fn from_executor_deps(deps: &ExecutorDeps) -> Self {
        let mut warnings = Vec::new();
        let block_private =
            should_block_private_addresses(&deps.env, deps.billing_enabled, &mut warnings);
        let user_agent = outbound_user_agent(&deps.env.app_version());
        let transport: Arc<dyn ConnectorTransport> =
            Arc::new(GuardedTransport::new(block_private, user_agent));
        let clouds = Clouds::new(Arc::clone(&deps.env))
            .ok()
            .map(|c| Arc::new(c.with_cache(Arc::clone(&deps.cache))));
        let encryption_secret = deps.service.encryption_secret();
        let encryption_secret =
            (!encryption_secret.is_empty()).then(|| encryption_secret.to_string());
        Self::new(LiveEvidenceDeps {
            pool: deps.pool.clone(),
            service: Arc::clone(&deps.service),
            clickhouse: deps.clickhouse.clone(),
            cache: Some(Arc::clone(&deps.cache)),
            clouds,
            transport,
            encryption_secret,
            previous_encryption_secret: deps.env.previous_encryption_secret(),
        })
    }

    /// Builds a runner from explicit [`LiveEvidenceDeps`].
    pub fn new(evidence_deps: LiveEvidenceDeps) -> Self {
        Self {
            evidence_deps,
            realtime: None,
            evidence_override: None,
            checks_override: None,
        }
    }

    /// Attaches a realtime emitter so CAS updates on `SecurityCaseStepCheck` notify open pages.
    #[must_use]
    pub fn with_realtime(mut self, realtime: Arc<dyn RealtimeEventEmitter>) -> Self {
        self.realtime = Some(realtime);
        self
    }

    /// Overrides the `Clouds` client (e.g. `Clouds::local(...)` in tests).
    #[must_use]
    pub fn with_clouds(mut self, clouds: Arc<Clouds>) -> Self {
        self.evidence_deps.clouds = Some(clouds);
        self
    }

    /// Overrides the `ConnectorTransport` (e.g. mock HTTP server in tests).
    #[must_use]
    pub fn with_transport(mut self, transport: Arc<dyn ConnectorTransport>) -> Self {
        self.evidence_deps.transport = transport;
        self
    }

    /// Overrides the evidence factory (for deterministic tests).
    #[must_use]
    pub fn with_evidence_factory(mut self, factory: EvidenceFactory) -> Self {
        self.evidence_override = Some(factory);
        self
    }

    /// Overrides the list of step checks run (for deterministic tests).
    #[must_use]
    pub fn with_checks(mut self, checks: Vec<Arc<dyn StepCheck>>) -> Self {
        self.checks_override = Some(checks);
        self
    }

    /// Sweeps due open security cases whose `nextStepCheckAt <= now`, oldest first
    /// (`SecurityCaseStepCheckRunner.checkDueCases`). Returns the count of cases looked at.
    pub async fn check_due_cases(&self, now: DateTime<Utc>) -> Result<usize, String> {
        let started_at = Instant::now();
        let mut values_by_project: HashMap<Uuid, CaseValues> = HashMap::new();
        let mut seen: HashSet<Uuid> = HashSet::new();
        let mut checked = 0usize;

        for _batch in 0..SECURITY_CASE_STEP_CHECK_MAX_BATCHES {
            let cases = load_due_cases(&self.evidence_deps.pool, now).await?;
            let fresh: Vec<CaseRecord> = cases
                .iter()
                .filter(|c| !seen.contains(&c.id))
                .cloned()
                .collect();
            if fresh.is_empty() {
                break;
            }
            for case in fresh {
                seen.insert(case.id);
                if let Err(err) = self
                    .check_case_record(&case, now, false, &mut values_by_project)
                    .await
                {
                    tracing::error!(
                        case_id = %case.id,
                        error = %err,
                        "SecurityCaseStepCheckRunner: could not check the steps of case"
                    );
                }
                checked += 1;
                if started_at.elapsed().as_millis() > SECURITY_CASE_STEP_CHECK_RUN_BUDGET_MS {
                    return Ok(checked);
                }
            }
            if (cases.len() as i64) < SECURITY_CASE_STEP_CHECK_BATCH_SIZE {
                break;
            }
        }

        Ok(checked)
    }

    /// Checks every step of a single case immediately (`SecurityCaseStepCheckRunner.checkCaseNow`).
    pub async fn check_case_now(
        &self,
        project_id: Uuid,
        security_case_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<StepCheckRunOutcome, String> {
        let Some(case) =
            load_one_case(&self.evidence_deps.pool, project_id, security_case_id).await?
        else {
            return Ok(StepCheckRunOutcome::default());
        };
        let mut values_by_project = HashMap::new();
        self.check_case_record(&case, now, true, &mut values_by_project)
            .await
    }

    async fn check_case_record(
        &self,
        case: &CaseRecord,
        now: DateTime<Utc>,
        is_every_step_due: bool,
        values_by_project: &mut HashMap<Uuid, CaseValues>,
    ) -> Result<StepCheckRunOutcome, String> {
        let lease = now + Duration::minutes(SECURITY_CASE_STEP_CHECK_LEASE_MINUTES);
        let claimed = cas_case_next_step_check_at(
            &self.evidence_deps.pool,
            case.id,
            case.next_step_check_at,
            Some(lease),
        )
        .await?;
        if !claimed {
            return Ok(StepCheckRunOutcome::default());
        }

        let mut next_step_check_at: Option<DateTime<Utc>> =
            Some(now + Duration::minutes(SECURITY_CASE_STEP_CHECK_IDLE_MINUTES));

        let run_result = self
            .run_claimed_case(
                case,
                now,
                is_every_step_due,
                values_by_project,
                &mut next_step_check_at,
            )
            .await;

        if run_result.is_err() {
            next_step_check_at =
                Some(now + Duration::minutes(SECURITY_CASE_STEP_CHECK_LEASE_MINUTES));
        }

        if let Err(err) = cas_case_next_step_check_at(
            &self.evidence_deps.pool,
            case.id,
            Some(lease),
            next_step_check_at,
        )
        .await
        {
            tracing::error!(
                case_id = %case.id,
                error = %err,
                "SecurityCaseStepCheckRunner: could not update nextStepCheckAt after check"
            );
        }

        run_result
    }

    async fn run_claimed_case(
        &self,
        case: &CaseRecord,
        now: DateTime<Utc>,
        is_every_step_due: bool,
        values_by_project: &mut HashMap<Uuid, CaseValues>,
        next_step_check_at: &mut Option<DateTime<Utc>>,
    ) -> Result<StepCheckRunOutcome, String> {
        let values = match values_by_project.get(&case.project_id) {
            Some(v) => v.clone(),
            None => {
                let loaded = CaseValues::read(&self.evidence_deps.pool, case.project_id).await?;
                values_by_project.insert(case.project_id, loaded.clone());
                loaded
            }
        };

        let stage = stage_from_flag(values.status_stage(case.status_id));
        if case.closed_at.is_some()
            || stage == SecurityCaseStage::Closed
            || is_setup_test_grouping_key(&case.grouping_key)
        {
            *next_step_check_at = None;
            return Ok(StepCheckRunOutcome {
                is_claimed: true,
                ..StepCheckRunOutcome::default()
            });
        }

        let (outcome, next_check_ats) = self
            .check_steps(case, now, stage, &values, is_every_step_due)
            .await?;

        *next_step_check_at = Some(get_case_next_step_check_at(&next_check_ats, now));

        if !outcome.checked_step_keys.is_empty()
            && is_security_case_ai_response_active(case.ai_response_state.as_deref())
        {
            nudge_ai_response(&self.evidence_deps.pool, case.project_id, case.id, now).await;
        }

        Ok(outcome)
    }

    async fn check_steps(
        &self,
        case: &CaseRecord,
        now: DateTime<Utc>,
        stage: SecurityCaseStage,
        values: &CaseValues,
        is_every_step_due: bool,
    ) -> Result<(StepCheckRunOutcome, Vec<DateTime<Utc>>), String> {
        let pool = &self.evidence_deps.pool;
        let service = &self.evidence_deps.service;
        let project_id = case.project_id;
        let case_id = case.id;
        let mut root_props = InteractionProps::root();
        root_props.tenant_id = Some(project_id.to_string());

        let matches_fut = async {
            match build_case_matches(
                pool,
                service,
                self.evidence_deps.clickhouse.as_ref(),
                project_id,
                case_id,
                &root_props,
                now,
            )
            .await
            {
                Ok(m) => m,
                Err(err) => {
                    tracing::error!(
                        case_id = %case_id,
                        error = %err,
                        "SecurityCaseStepCheckRunner: could not read the detections of case"
                    );
                    None
                }
            }
        };

        let (matches, playbooks, runs, tasks, rows) = tokio::join!(
            matches_fut,
            load_enabled_playbooks(pool, project_id),
            load_playbook_runs(pool, project_id, case_id),
            load_case_tasks(pool, project_id, case_id),
            load_step_check_rows(pool, project_id, case_id),
        );

        let playbooks = playbooks?;
        let runs = runs?;
        let tasks = tasks?;
        let rows = rows?;

        let response_checks: Vec<ResponseStepCheck> = rows
            .iter()
            .filter_map(|row| {
                let step_key = row.step_key.trim();
                let state = SecurityCaseStepCheckState::parse(&row.state)?;
                let evidence = read_step_check_evidence(row.evidence.as_ref())?;
                if step_key.is_empty() {
                    return None;
                }
                Some(ResponseStepCheck {
                    step_key: step_key.to_string(),
                    state,
                    evidence,
                    checked_at: row.checked_at,
                    state_since: row.state_since,
                })
            })
            .collect();

        let contained_status_id = values.contained_status();
        let (ran_playbook_ids, playbook_run_states) = read_playbook_runs(&runs);
        let entities = read_security_entities(case.entities.as_ref());

        let plan_input = ResponsePlanInput {
            entities: entities.clone(),
            mitre_tactics: case.mitre_tactics.clone(),
            mitre_techniques: case.mitre_techniques.clone(),
            is_assigned: is_security_case_taken(
                case.assigned_to_user_id,
                case.ai_took_case_at,
                case.ai_response_state.as_deref(),
            ),
            has_incident: case.incident_id.is_some(),
            stage,
            has_contained_status: contained_status_id.is_some(),
            matches: matches.clone(),
            playbooks,
            ran_playbook_ids,
            playbook_run_states,
            tasks: tasks.clone(),
            ai: Some(ResponsePlanAiInput {
                suggested_playbook_id: case.ai_suggested_playbook_id.map(|id| id.to_string()),
                report: case.ai_triage_report.clone(),
            }),
            checks: response_checks.clone(),
        };
        let plan = build_response_plan(&plan_input);
        let step_case = StepCheckCase {
            project_id,
            security_case_id: case_id,
            created_at: case.created_at,
            first_detected_at: case.first_detected_at,
            last_detected_at: case.last_detected_at,
            entities,
            matches,
            plan: plan.clone(),
            has_incident: plan_input.has_incident,
        };

        let evidence: Arc<dyn StepCheckEvidence> = match &self.evidence_override {
            Some(factory) => factory(&step_case),
            None => Arc::new(LiveStepCheckEvidence::new(
                self.evidence_deps.clone(),
                step_case.clone(),
                now,
            )),
        };

        let checks = self.checks_override.clone().unwrap_or_else(get_step_checks);

        let rows_by_key: HashMap<&str, &ExistingStepCheckRow> =
            rows.iter().map(|row| (row.step_key.trim(), row)).collect();
        let checks_by_key: HashMap<String, ResponseStepCheck> = response_checks
            .iter()
            .cloned()
            .map(|c| (c.step_key.clone(), c))
            .collect();
        let mut tasks_by_key: HashMap<String, ResponseTask> = HashMap::new();
        for task in &tasks {
            if !tasks_by_key.contains_key(&task.response_step_key) || task.is_done {
                tasks_by_key.insert(task.response_step_key.clone(), task.clone());
            }
        }

        let mut next_check_ats: Vec<DateTime<Utc>> = Vec::new();
        let mut outcome = StepCheckRunOutcome {
            is_claimed: true,
            ..StepCheckRunOutcome::default()
        };
        let mut settled_by_key: HashMap<String, ResponseStepCheck> = checks_by_key.clone();

        for step in &plan.steps {
            let Some(check) = get_step_check(&step.key, &checks) else {
                continue;
            };
            let existing_row = rows_by_key.get(step.key.as_str()).copied();
            let is_due = is_every_step_due
                || existing_row.is_none()
                || existing_row
                    .and_then(|r| r.next_check_at)
                    .is_none_or(|at| at <= now);
            if !is_due {
                if let Some(at) = existing_row.and_then(|r| r.next_check_at) {
                    next_check_ats.push(at);
                }
                continue;
            }

            let target = StepCheckTarget {
                step: step.clone(),
                value: get_step_value(step),
                previous: checks_by_key.get(&step.key).cloned(),
                task: tasks_by_key.get(&step.key).cloned(),
            };
            let context = StepCheckContext {
                security_case: &step_case,
                target: &target,
                now,
                evidence: evidence.as_ref(),
            };
            let Some(result): Option<StepCheckResult> = check.check(&context).await else {
                continue;
            };

            let settled = settle_step_check(
                target.previous.as_ref(),
                result,
                now,
                check.interval_in_minutes(),
            );
            let is_written = self
                .write_step_check(project_id, case_id, &step.key, existing_row, &settled, now)
                .await?;
            next_check_ats.push(settled.next_check_at);

            if !is_written {
                continue;
            }

            outcome.checked_step_keys.push(step.key.clone());
            settled_by_key.insert(
                step.key.clone(),
                ResponseStepCheck {
                    step_key: step.key.clone(),
                    state: settled.state,
                    evidence: settled.evidence.clone(),
                    checked_at: Some(now),
                    state_since: Some(settled.state_since),
                },
            );

            if settled.is_new_regression {
                outcome.regressed_step_keys.push(step.key.clone());
                self.say_regressed(project_id, case_id, step, &settled.evidence, now)
                    .await;
            }
        }

        // Auto-Contained when every containment step is verified by OneUptime's own check.
        let mut checked_input = plan_input;
        checked_input.checks = settled_by_key.into_values().collect();
        let checked_plan = build_response_plan(&checked_input);

        if checked_plan.is_containment_verified
            && stage < SecurityCaseStage::Contained
            && is_marking_contained_on(pool, project_id).await?
        {
            if let Some(contained_id) = contained_status_id {
                let cases_table = table("SecurityCase").map_err(|e| e.to_string())?;
                let mut data = Map::new();
                data.insert(
                    "securityCaseStatusId".to_string(),
                    Value::String(contained_id.to_string()),
                );
                let mut props = InteractionProps::root();
                props.tenant_id = Some(project_id.to_string());
                let mut update_by = UpdateBy::by_id(case_id, data, props);
                update_by
                    .misc_data_props
                    .insert(CONTAINED_BY_CHECKS_KEY.to_string(), Value::Bool(true));
                service
                    .update_by(cases_table, update_by)
                    .await
                    .map_err(|e| {
                        format!("failed to mark security case {case_id} Contained: {e}")
                    })?;
                outcome.is_contained = true;
            }
        }

        Ok((outcome, next_check_ats))
    }

    async fn write_step_check(
        &self,
        project_id: Uuid,
        security_case_id: Uuid,
        step_key: &str,
        existing: Option<&ExistingStepCheckRow>,
        settled: &SettledStepCheck,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let evidence_json = serde_json::to_value(&settled.evidence)
            .map_err(|e| format!("failed to serialize step check evidence: {e}"))?;
        if let Some(row) = existing {
            let res = sqlx::query(
                r#"UPDATE "SecurityCaseStepCheck"
                   SET "state" = $1,
                       "evidence" = $2,
                       "checkedAt" = $3,
                       "stateSince" = $4,
                       "nextCheckAt" = $5,
                       "updatedAt" = $3
                   WHERE "_id" = $6
                     AND "deletedAt" IS NULL
                     AND "checkedAt" IS NOT DISTINCT FROM $7"#,
            )
            .bind(settled.state.as_str())
            .bind(&evidence_json)
            .bind(now)
            .bind(settled.state_since)
            .bind(settled.next_check_at)
            .bind(row.id)
            .bind(row.checked_at)
            .execute(&self.evidence_deps.pool)
            .await
            .map_err(|e| format!("failed to update SecurityCaseStepCheck {}: {e}", row.id))?;
            let written = res.rows_affected() > 0;
            if written {
                if let Some(realtime) = &self.realtime {
                    realtime
                        .emit_realtime(RealtimeEvent {
                            table_name: "SecurityCaseStepCheck".to_string(),
                            event_type: "update".to_string(),
                            record_id: row.id.to_string(),
                            tenant_id: Some(project_id.to_string()),
                        })
                        .await;
                }
            }
            return Ok(written);
        }

        let check_table = table("SecurityCaseStepCheck").map_err(|e| e.to_string())?;
        let mut record = Map::new();
        record.insert("projectId".to_string(), json!(project_id.to_string()));
        record.insert(
            "securityCaseId".to_string(),
            json!(security_case_id.to_string()),
        );
        record.insert("stepKey".to_string(), json!(step_key));
        record.insert("state".to_string(), json!(settled.state.as_str()));
        record.insert("evidence".to_string(), evidence_json);
        record.insert("checkedAt".to_string(), json!(date_text(now)));
        record.insert(
            "stateSince".to_string(),
            json!(date_text(settled.state_since)),
        );
        record.insert(
            "nextCheckAt".to_string(),
            json!(date_text(settled.next_check_at)),
        );

        let mut create_props = InteractionProps::root();
        create_props.tenant_id = Some(project_id.to_string());
        match self
            .evidence_deps
            .service
            .create(check_table, record, &create_props, Vec::new())
            .await
        {
            Ok(_) => Ok(true),
            Err(err) => {
                // One check per (securityCaseId, stepKey): another worker wrote it first.
                tracing::debug!(
                    step_key,
                    case_id = %security_case_id,
                    error = %err,
                    "SecurityCaseStepCheckRunner: step check was written by another worker"
                );
                Ok(false)
            }
        }
    }

    async fn say_regressed(
        &self,
        project_id: Uuid,
        security_case_id: Uuid,
        step: &ResponseStep,
        evidence: &SecurityCaseStepCheckEvidence,
        now: DateTime<Utc>,
    ) {
        let line = word_step_check_sentence_english_utc(&evidence.sentence);
        let step_text = step
            .ai_text
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| step.rule_text.as_deref().filter(|s| !s.is_empty()))
            .map(str::to_string)
            .unwrap_or_else(|| step.text.render_english());

        let feed_info = FeedMarkdown::builder()
            .lit("🚨 ")
            .text(&line)
            .build()
            .into_string();
        let more_info = (!step_text.is_empty()).then(|| {
            FeedMarkdown::builder()
                .lit("Response Plan step: **")
                .text(&step_text)
                .lit("**")
                .build()
                .into_string()
        });

        let project_str = project_id.to_string();
        let case_str = security_case_id.to_string();
        create_security_case_feed_item(
            &self.evidence_deps.service,
            &SecurityCaseFeedItem {
                project_id: &project_str,
                security_case_id: &case_str,
                feed_info_in_markdown: &feed_info,
                event_type: FEED_EVENT_STEP_CHECK,
                more_information_in_markdown: more_info.as_deref(),
                display_color: Some(RED_500),
                user_id: None,
                posted_at: Some(now),
            },
        )
        .await;

        let job = step_regressed_job(project_id, security_case_id, &step.key, &step_text);
        enqueue(
            Some(&self.evidence_deps.pool),
            &job,
            &format!(
                "SecurityCaseNotifications: could not queue StepRegressed notification for case {security_case_id}:"
            ),
        )
        .await;
    }
}

/// Asks OneUptime AI to look at a case again immediately when it is actively working it
/// (`SecurityCaseResponseNudge.lookNow`). Never fails the caller.
pub async fn nudge_ai_response(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
    now: DateTime<Utc>,
) {
    for state in AI_ACTIVE_RESPONSE_STATES {
        match sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiNextLookAt" = $1
               WHERE "_id" = $2
                 AND "projectId" = $3
                 AND "aiResponseState" = $4
                 AND "deletedAt" IS NULL"#,
        )
        .bind(now)
        .bind(security_case_id)
        .bind(project_id)
        .bind(state)
        .execute(pool)
        .await
        {
            Ok(res) if res.rows_affected() > 0 => return,
            Ok(_) => {}
            Err(err) => {
                tracing::error!(
                    case_id = %security_case_id,
                    error = %err,
                    "SecurityCaseResponseNudge: could not ask OneUptime AI to look at case again"
                );
                return;
            }
        }
    }
}

fn stage_from_flag(flag: Option<&'static str>) -> SecurityCaseStage {
    match flag {
        Some(ACKNOWLEDGED_STATUS) => SecurityCaseStage::Acknowledged,
        Some(CONTAINED_STATUS) => SecurityCaseStage::Contained,
        Some(CLOSED_STATUS) => SecurityCaseStage::Closed,
        _ => SecurityCaseStage::New,
    }
}

async fn is_marking_contained_on(pool: &PgPool, project_id: Uuid) -> Result<bool, String> {
    let flag: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "markSecurityCaseContainedWhenVerified"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to read Project {project_id}: {e}"))?;
    Ok(flag.flatten() != Some(false))
}

async fn cas_case_next_step_check_at(
    pool: &PgPool,
    case_id: Uuid,
    expected: Option<DateTime<Utc>>,
    next: Option<DateTime<Utc>>,
) -> Result<bool, String> {
    let res = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "nextStepCheckAt" = $1
           WHERE "_id" = $2
             AND "deletedAt" IS NULL
             AND "nextStepCheckAt" IS NOT DISTINCT FROM $3"#,
    )
    .bind(next)
    .bind(case_id)
    .bind(expected)
    .execute(pool)
    .await
    .map_err(|e| format!("failed to CAS SecurityCase.nextStepCheckAt for {case_id}: {e}"))?;
    Ok(res.rows_affected() > 0)
}

const CASE_SELECT_SQL: &str = r#"SELECT "_id", "projectId", "groupingKey", "securityCaseStatusId",
    "entities", "mitreTactics", "mitreTechniques", "assignedToUserId", "incidentId",
    "aiSuggestedPlaybookId", "aiTriageReport", "createdAt", "firstDetectedAt",
    "lastDetectedAt", "closedAt", "nextStepCheckAt", "aiResponseState", "aiTookCaseAt"
    FROM "SecurityCase""#;

fn parse_string_array(val: Option<Value>) -> Vec<String> {
    match val {
        Some(Value::Array(arr)) => arr
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

fn case_from_row(row: &sqlx::postgres::PgRow, fallback_now: DateTime<Utc>) -> Option<CaseRecord> {
    let id: Uuid = row.try_get("_id").ok()?;
    let project_id: Uuid = row.try_get("projectId").ok()?;
    Some(CaseRecord {
        id,
        project_id,
        grouping_key: row
            .try_get::<Option<String>, _>("groupingKey")
            .ok()
            .flatten()
            .unwrap_or_default(),
        status_id: row.try_get("securityCaseStatusId").ok().flatten(),
        entities: row.try_get("entities").ok().flatten(),
        mitre_tactics: parse_string_array(row.try_get("mitreTactics").ok().flatten()),
        mitre_techniques: parse_string_array(row.try_get("mitreTechniques").ok().flatten()),
        assigned_to_user_id: row.try_get("assignedToUserId").ok().flatten(),
        incident_id: row.try_get("incidentId").ok().flatten(),
        ai_suggested_playbook_id: row.try_get("aiSuggestedPlaybookId").ok().flatten(),
        ai_triage_report: row.try_get("aiTriageReport").ok().flatten(),
        created_at: row
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
            .ok()
            .flatten()
            .unwrap_or(fallback_now),
        first_detected_at: row.try_get("firstDetectedAt").ok().flatten(),
        last_detected_at: row.try_get("lastDetectedAt").ok().flatten(),
        closed_at: row.try_get("closedAt").ok().flatten(),
        next_step_check_at: row.try_get("nextStepCheckAt").ok().flatten(),
        ai_response_state: row.try_get("aiResponseState").ok().flatten(),
        ai_took_case_at: row.try_get("aiTookCaseAt").ok().flatten(),
    })
}

async fn load_due_cases(pool: &PgPool, now: DateTime<Utc>) -> Result<Vec<CaseRecord>, String> {
    let sql = format!(
        r#"{CASE_SELECT_SQL}
           WHERE "nextStepCheckAt" <= $1
             AND "deletedAt" IS NULL
           ORDER BY "nextStepCheckAt" ASC
           LIMIT $2"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(now)
        .bind(SECURITY_CASE_STEP_CHECK_BATCH_SIZE)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("failed to load due security cases: {e}"))?;
    Ok(rows.iter().filter_map(|r| case_from_row(r, now)).collect())
}

async fn load_one_case(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<Option<CaseRecord>, String> {
    let sql = format!(
        r#"{CASE_SELECT_SQL}
           WHERE "_id" = $1
             AND "projectId" = $2
             AND "deletedAt" IS NULL
           LIMIT 1"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(security_case_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| format!("failed to load security case {security_case_id}: {e}"))?;
    Ok(row.as_ref().and_then(|r| case_from_row(r, Utc::now())))
}

async fn load_enabled_playbooks(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<ResponsePlaybook>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "steps"
           FROM "SecurityPlaybook"
           WHERE "projectId" = $1
             AND COALESCE("isEnabled", true) = true
             AND "deletedAt" IS NULL
           ORDER BY "name" ASC
           LIMIT 100"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("failed to load enabled playbooks: {e}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let steps_raw: Option<Value> = row.try_get("steps").ok().flatten();
        // Match Node's `readResponsePlaybooks`: read each step's `action` independently so a step
        // whose config cannot be parsed is left out rather than dropping the whole playbook.
        let mut actions: Vec<String> = Vec::new();
        if let Some(Value::Array(steps)) = steps_raw {
            for step in steps {
                if let Some(act) = step
                    .as_object()
                    .and_then(|obj| obj.get("action"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    if !actions.iter().any(|a| a == act) {
                        actions.push(act.to_string());
                    }
                }
            }
        }
        let trimmed_name = name.trim();
        let display_name = if trimmed_name.is_empty() {
            id.to_string()
        } else {
            trimmed_name.to_string()
        };
        out.push(ResponsePlaybook {
            id: id.to_string(),
            name: display_name,
            actions,
        });
    }
    Ok(out)
}

async fn load_playbook_runs(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<Vec<(String, String)>, String> {
    let rows = sqlx::query(
        r#"SELECT "securityPlaybookId", "status"
           FROM "SecurityPlaybookRun"
           WHERE "projectId" = $1
             AND "securityCaseId" = $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 100"#,
    )
    .bind(project_id)
    .bind(security_case_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("failed to load playbook runs: {e}"))?;

    Ok(rows
        .into_iter()
        .map(|row| {
            let pb_id = row
                .try_get::<Option<Uuid>, _>("securityPlaybookId")
                .ok()
                .flatten()
                .map(|u| u.to_string())
                .unwrap_or_default();
            let status = row
                .try_get::<Option<String>, _>("status")
                .ok()
                .flatten()
                .unwrap_or_default();
            (pb_id, status)
        })
        .collect())
}

async fn load_case_tasks(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<Vec<ResponseTask>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "isDone", "doneAt", "responseStepKey"
           FROM "SecurityCaseTask"
           WHERE "projectId" = $1
             AND "securityCaseId" = $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 200"#,
    )
    .bind(project_id)
    .bind(security_case_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("failed to load security case tasks: {e}"))?;

    let mut out = Vec::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let step_key = row
            .try_get::<Option<String>, _>("responseStepKey")
            .ok()
            .flatten()
            .unwrap_or_default();
        let trimmed = step_key.trim();
        if trimmed.is_empty() {
            continue;
        }
        out.push(ResponseTask {
            id: id.to_string(),
            response_step_key: trimmed.to_string(),
            is_done: row
                .try_get::<Option<bool>, _>("isDone")
                .ok()
                .flatten()
                .unwrap_or(false),
            done_at: row.try_get("doneAt").ok().flatten(),
            done_by_name: None,
        });
    }
    Ok(out)
}

async fn load_step_check_rows(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<Vec<ExistingStepCheckRow>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "stepKey", "state", "evidence", "checkedAt", "stateSince", "nextCheckAt"
           FROM "SecurityCaseStepCheck"
           WHERE "projectId" = $1
             AND "securityCaseId" = $2
             AND "deletedAt" IS NULL
           LIMIT 100"#,
    )
    .bind(project_id)
    .bind(security_case_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("failed to load step check rows: {e}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        out.push(ExistingStepCheckRow {
            id,
            step_key: row
                .try_get::<Option<String>, _>("stepKey")
                .ok()
                .flatten()
                .unwrap_or_default(),
            state: row
                .try_get::<Option<String>, _>("state")
                .ok()
                .flatten()
                .unwrap_or_default(),
            evidence: row.try_get("evidence").ok().flatten(),
            checked_at: row.try_get("checkedAt").ok().flatten(),
            state_since: row.try_get("stateSince").ok().flatten(),
            next_check_at: row.try_get("nextCheckAt").ok().flatten(),
        });
    }
    Ok(out)
}

/// Worker executor handling `SecurityCases:CheckResponseSteps` and
/// `SecurityCases:CheckResponseStepsNow`.
#[derive(Debug)]
pub struct SecurityCaseStepCheckExecutor {
    runner: SecurityCaseStepCheckRunner,
}

impl SecurityCaseStepCheckExecutor {
    /// Builds an executor from `ExecutorDeps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self {
            runner: SecurityCaseStepCheckRunner::from_executor_deps(&deps),
        }
    }

    /// Attaches a realtime emitter for CAS step-check updates.
    #[must_use]
    pub fn with_realtime(mut self, realtime: Arc<dyn RealtimeEventEmitter>) -> Self {
        self.runner = self.runner.with_realtime(realtime);
        self
    }

    /// Overrides the `Clouds` client (used by mock-server integration tests).
    #[must_use]
    pub fn with_clouds(mut self, clouds: Arc<Clouds>) -> Self {
        self.runner = self.runner.with_clouds(clouds);
        self
    }

    /// Overrides the `ConnectorTransport` (used by mock-server integration tests).
    #[must_use]
    pub fn with_transport(mut self, transport: Arc<dyn ConnectorTransport>) -> Self {
        self.runner = self.runner.with_transport(transport);
        self
    }

    /// Returns a reference to the underlying runner.
    pub fn runner(&self) -> &SecurityCaseStepCheckRunner {
        &self.runner
    }
}

fn payload_uuid(payload: &Value, key: &str) -> Option<Uuid> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .and_then(|s| Uuid::try_parse(s.trim()).ok())
}

#[async_trait]
impl DomainJobExecutor for SecurityCaseStepCheckExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let now = Utc::now();
        match spec.name {
            CHECK_RESPONSE_STEPS_JOB => {
                let checked = self
                    .runner
                    .check_due_cases(now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: checked as u64,
                    summary: format!(
                        "{CHECK_RESPONSE_STEPS_JOB}: checked {checked} security case(s)"
                    ),
                })
            }
            CHECK_RESPONSE_STEPS_NOW_JOB => {
                let Some(project_id) = payload_uuid(&ctx.payload, "projectId") else {
                    tracing::warn!(
                        "SecurityCaseStepChecks: a step check job without its project or case was dropped."
                    );
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "Dropped step check job missing projectId".to_string(),
                    });
                };
                let Some(case_id) = payload_uuid(&ctx.payload, "securityCaseId") else {
                    tracing::warn!(
                        "SecurityCaseStepChecks: a step check job without its project or case was dropped."
                    );
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "Dropped step check job missing securityCaseId".to_string(),
                    });
                };
                let outcome = self
                    .runner
                    .check_case_now(project_id, case_id, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: outcome.checked_step_keys.len() as u64,
                    summary: format!(
                        "{CHECK_RESPONSE_STEPS_NOW_JOB}: case {case_id} checked {} step(s), {} regressed, contained={}",
                        outcome.checked_step_keys.len(),
                        outcome.regressed_step_keys.len(),
                        outcome.is_contained
                    ),
                })
            }
            other => Err(HandlerError::Failed(format!(
                "SecurityCaseStepCheckExecutor received unexpected job {other}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_config::EnvSource;
    use ou_db_pg::{InMemoryPgExecutor, PgService, PgServiceConfig};
    use sqlx::postgres::PgPoolOptions;

    #[tokio::test]
    async fn step_check_runner_blocks_private_addresses_when_billing_enabled_even_if_env_false(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPoolOptions::new().connect_lazy("postgres://127.0.0.1:1/unused")?;
        let service = Arc::new(PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        ));
        let cloud_env = Arc::new(EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]));
        let cloud_deps = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&service),
            Arc::new(LocalCacheBackend::new(64)),
        )
        .with_env(cloud_env)
        .with_billing_enabled(true);
        let cloud = SecurityCaseStepCheckRunner::from_executor_deps(&cloud_deps);
        for url in ["http://10.0.0.1/", "http://192.168.1.10/"] {
            assert!(
                cloud
                    .evidence_deps
                    .transport
                    .assert_url_allowed(url)
                    .await
                    .is_err(),
                "cloud SecurityCaseStepCheckRunner must block {url}"
            );
        }

        let self_hosted_env = Arc::new(EnvSource::from_pairs([
            ("BILLING_ENABLED", "false"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]));
        let self_hosted_deps =
            ExecutorDeps::new(pool, service, Arc::new(LocalCacheBackend::new(64)))
                .with_env(self_hosted_env)
                .with_billing_enabled(false);
        let self_hosted = SecurityCaseStepCheckRunner::from_executor_deps(&self_hosted_deps);
        for url in ["http://10.0.0.1/", "http://192.168.1.10/"] {
            assert!(
                self_hosted
                    .evidence_deps
                    .transport
                    .assert_url_allowed(url)
                    .await
                    .is_ok(),
                "self-hosted SecurityCaseStepCheckRunner must allow {url}"
            );
        }
        Ok(())
    }
}
