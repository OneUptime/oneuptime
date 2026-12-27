//! Every-minute and on-demand Response Plan step-check runner and worker executor
//! (`SecurityCaseStepCheckRunner.ts`, `SecurityCaseStepChecks.ts`,
//! `SecurityCaseResponseNudge.ts`).

use crate::security_case_ai_response::nudge_ai_look_now;
use crate::security_case_context::matches::SecurityCaseMatchesJson;
use crate::security_case_notifications::kept_with::QueuedWith;
use crate::security_case_notifications::{is_setup_test_grouping_key, step_regressed_job};
use crate::security_case_step_checks::case_plan::{CaseRecord, PlanFacts, StepCheckRow};
use crate::security_case_step_checks::checks::{get_step_check, get_step_checks};
use crate::security_case_step_checks::evidence::{LiveEvidenceDeps, LiveStepCheckEvidence};
use crate::security_case_step_checks::response_plan::{
    build_response_plan, get_step_value, is_security_case_ai_response_active, ResponseStep,
    ResponseStepCheck, ResponseTask, SecurityCaseStage,
};
use crate::security_case_step_checks::types::{
    get_case_next_step_check_at, settle_step_check, word_step_check_sentence_english_utc,
    SecurityCaseStepCheckEvidence, SettledStepCheck, StepCheck, StepCheckCase, StepCheckContext,
    StepCheckEvidence, StepCheckResult, StepCheckTarget,
};
use crate::security_case_values::CaseValues;
use crate::security_data_hooks::common::{date_text, enqueue_with, table};
use crate::security_data_hooks::security_case::CONTAINED_BY_CHECKS_KEY;
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use crate::security_detection::job_uuid;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_config::should_block_private_addresses;
use ou_db_pg::{CreateBy, InteractionProps, RealtimeEvent, RealtimeEventEmitter, UpdateBy};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_http_kit::outbound_user_agent;
use ou_jobs::JobError;
use ou_markdown::FeedMarkdown;
use ou_model_hooks::feed::RED_500;
use ou_runtime::job_failures::one_failed;
use ou_security_connectors::transport::{ConnectorTransport, GuardedTransport};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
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
/// When a case is read again whose detections, rules or events were not all read.
const UNREAD_CASE_RECHECK_MINUTES: i64 = 10;
/// Sweep time budget in milliseconds (`SECURITY_CASE_STEP_CHECK_RUN_BUDGET_MS`).
pub const SECURITY_CASE_STEP_CHECK_RUN_BUDGET_MS: u128 = 3 * 60 * 1000;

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
    /// Whether a check says something it did not say before.
    pub has_news: bool,
    /// True when this run moved the case to `Contained`.
    pub is_contained: bool,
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
        let clouds = Clouds::new(Arc::clone(&deps.env), Some(Arc::clone(&deps.cache)))
            .ok()
            .map(Arc::new);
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
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_evidence_factory(mut self, factory: EvidenceFactory) -> Self {
        self.evidence_override = Some(factory);
        self
    }

    /// Overrides the list of step checks run (for deterministic tests).
    #[cfg(any(test, feature = "testkit"))]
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
            let cases = CaseRecord::read_due(
                &self.evidence_deps.pool,
                now,
                SECURITY_CASE_STEP_CHECK_BATCH_SIZE,
            )
            .await?;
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
                    one_failed("security cases", &err);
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
            CaseRecord::read(&self.evidence_deps.pool, project_id, security_case_id).await?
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

        let stage = case.stage(&values);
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

        if outcome.has_news
            && is_security_case_ai_response_active(case.ai_response_state.as_deref())
        {
            nudge_ai_look_now(&self.evidence_deps.pool, case.project_id, case.id, now).await;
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
        let (matches, facts) = tokio::join!(
            case.matches(pool, service, self.evidence_deps.clickhouse.as_ref(), now),
            PlanFacts::read(pool, case, values),
        );
        let matches = matches.unwrap_or_else(|error| {
            tracing::error!(
                %case_id,
                %error,
                "SecurityCaseStepCheckRunner: could not read the detections of case"
            );
            None
        });
        let PlanFacts {
            check_rows: rows,
            input: mut plan_input,
        } = facts?;
        let is_plan_whole = matches
            .as_ref()
            .is_some_and(SecurityCaseMatchesJson::is_whole);
        plan_input.matches = matches.clone();
        let plan = build_response_plan(&plan_input);
        let step_case = StepCheckCase {
            project_id,
            security_case_id: case_id,
            created_at: case.created_at,
            first_detected_at: case.first_detected_at,
            last_detected_at: case.last_detected_at,
            entities: plan_input.entities.clone(),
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

        let rows_by_key: HashMap<&str, &StepCheckRow> =
            rows.iter().map(|row| (row.step_key.trim(), row)).collect();
        let checks_by_key: HashMap<String, ResponseStepCheck> = plan_input
            .checks
            .iter()
            .cloned()
            .map(|c| (c.step_key.clone(), c))
            .collect();
        let mut tasks_by_key: HashMap<String, ResponseTask> = HashMap::new();
        for task in &plan_input.tasks {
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
                .write_step_check(project_id, case_id, step, existing_row, &settled, now)
                .await?;
            next_check_ats.push(settled.next_check_at);

            if !is_written {
                continue;
            }

            outcome.checked_step_keys.push(step.key.clone());
            outcome.has_news |= is_news(target.previous.as_ref(), &settled);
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

        // A plan made from a part of the case may lack a step that is still open: the case stays
        // as it is, and is read again soon.
        if !is_plan_whole {
            next_check_ats.push(now + Duration::minutes(UNREAD_CASE_RECHECK_MINUTES));
        }

        // Auto-Contained when every containment step is verified by OneUptime's own check.
        let mut checked_input = plan_input;
        checked_input.checks = settled_by_key.into_values().collect();
        let checked_plan = build_response_plan(&checked_input);

        if is_plan_whole
            && checked_plan.is_containment_verified
            && stage < SecurityCaseStage::Contained
            && is_marking_contained_on(pool, project_id).await?
        {
            if let Some(contained_id) = values.contained_status() {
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

    /// Writes what a step's check found, and queues the notice of a step that stopped holding
    /// with it. False when another worker wrote it first.
    async fn write_step_check(
        &self,
        project_id: Uuid,
        security_case_id: Uuid,
        step: &ResponseStep,
        existing: Option<&StepCheckRow>,
        settled: &SettledStepCheck,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let evidence_json = serde_json::to_value(&settled.evidence)
            .map_err(|e| format!("failed to serialize step check evidence: {e}"))?;
        let notice = settled
            .is_new_regression
            .then(|| step_regressed_job(project_id, security_case_id, &step.key, &words_of(step)));
        if let Some(row) = existing {
            let writing = async {
                let mut transaction = self.evidence_deps.pool.begin().await?;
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
                .execute(&mut *transaction)
                .await?;
                let written = res.rows_affected() > 0;
                if let Some(notice) = notice.as_ref().filter(|_| written) {
                    enqueue_with(&mut transaction, notice).await?;
                }
                transaction.commit().await?;
                Ok::<_, JobError>(written)
            };
            let written = writing
                .await
                .map_err(|e| format!("failed to update SecurityCaseStepCheck {}: {e}", row.id))?;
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
        record.insert("stepKey".to_string(), json!(step.key));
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
        let mut create_by = CreateBy::new(record, create_props);
        if let Some(notice) = notice {
            create_by.writes.push(Arc::new(QueuedWith(vec![notice])));
        }
        let service = &self.evidence_deps.service;
        match service.create_with(check_table, create_by).await {
            Ok(_) => Ok(true),
            Err(err) => {
                // One check per (securityCaseId, stepKey): another worker wrote it first.
                tracing::debug!(
                    step_key = step.key,
                    case_id = %security_case_id,
                    error = %err,
                    "SecurityCaseStepCheckRunner: step check was written by another worker"
                );
                Ok(false)
            }
        }
    }

    /// Says on the case's timeline that a step stopped holding.
    async fn say_regressed(
        &self,
        project_id: Uuid,
        security_case_id: Uuid,
        step: &ResponseStep,
        evidence: &SecurityCaseStepCheckEvidence,
        now: DateTime<Utc>,
    ) {
        let line = word_step_check_sentence_english_utc(&evidence.sentence);
        let step_text = words_of(step);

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
    }
}

/// A step's own words: OneUptime AI's, else the rule's, else the plan's.
fn words_of(step: &ResponseStep) -> String {
    step.ai_text
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| step.rule_text.as_deref().filter(|s| !s.is_empty()))
        .map(str::to_string)
        .unwrap_or_else(|| step.text.render_english())
}

/// Whether a step's check tells OneUptime AI, which works the case, something it did not know:
/// what it does next hangs on the check's state and on what is known of an address. The same
/// answer read again a few minutes later is no news.
fn is_news(previous: Option<&ResponseStepCheck>, settled: &SettledStepCheck) -> bool {
    previous.is_none_or(|previous| {
        previous.state != settled.state
            || ["reason", "isOwnAddress", "signedInUsers"]
                .into_iter()
                .any(|key| previous.evidence.data.get(key) != settled.evidence.data.get(key))
    })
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
    #[cfg(any(test, feature = "testkit"))]
    pub fn runner(&self) -> &SecurityCaseStepCheckRunner {
        &self.runner
    }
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
                let Some(project_id) = job_uuid(ctx, "projectId") else {
                    tracing::warn!(
                        "SecurityCaseStepChecks: a step check job without its project or case was dropped."
                    );
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "Dropped step check job missing projectId".to_string(),
                    });
                };
                let Some(case_id) = job_uuid(ctx, "securityCaseId") else {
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
