//! Runs OneUptime AI's Data Security jobs (Node's `Workers/Jobs/DataSecurity/DataSecurityJobs.ts`
//! at `9d77202ce4e`):
//!
//! - OneUptime AI's work on one issue that opened, or opened again (`DataSecurity:AiEvaluateIssue`).
//!   The owners' email it holds is sent by [`crate::data_security::executor`].
//! - A project's issues grouped by what made them, and the fix of each open group proposed
//!   (`DataSecurity:GroupIssues`). It is registered here over [`crate::data_security::executor`]'s,
//!   which only groups: a server's registry holds this one. Each group whose facts changed is then
//!   named by OneUptime AI (`DataSecurity:NameIssueGroups`).
//! - The exposure a Critical issue opened a security case for, assessed on its own (reading the
//!   store's own access logs for the exposure window where it logs its reads) and written up
//!   by OneUptime AI as the project's Data Security AI rules allow (`DataSecurity:AssessExposure`,
//!   [`crate::data_security::exposure::run`]).
//! - Every day, OneUptime AI's owners for the stores that have none, in each project with
//!   automatic Data Security AI on (`DataSecurity:ProposeStoreOwners` queues
//!   `DataSecurity:ProposeProjectStoreOwners` per project); a few minutes after a store's owners
//!   are proposed, the owner rules they share (`DataSecurity:ProposeOwnerRules`).
//! - Every hour, the end of each change that was started and never said what came of it, and the
//!   data types that are being checked (`DataSecurity:DecideDataTypes`).
//!
//! While Data Security is switched off on the server, its schedule queues nothing.
//!
//! A job that asks the project's model waits for it as long as the model's provider gives it.
//! Those of one project, and all of them together, have only so many places on a server, so a slow
//! model holds up no other project and no other kind of job.

use super::data_types::discover_data_types_for_project;
use super::engine::evaluate_issue;
use super::field_suggestion::suggest_fields_for_store;
use super::finding_verdicts::judge_findings_for_store;
use super::group_fix_proof::prove_for_project;
use super::group_naming::UnnamedGroups;
use super::group_proposals::{propose_in_turn, ProposedInTurn};
use super::jobs::{
    automatic_ai_projects, queue_data_type_discovery, queue_group_naming, queue_record_drafting,
    queue_store_owner_proposals, DECIDE_DATA_TYPES_SCHEDULE, DISCOVER_DATA_TYPES_JOB,
    DRAFT_RECORDS_JOB, DRAFT_RECORDS_SCHEDULE, JUDGE_FINDINGS_JOB, NAME_ISSUE_GROUPS_JOB,
    PROPOSE_OWNER_RULES_JOB, PROPOSE_STORE_OWNERS_JOB, PROPOSE_STORE_OWNERS_SCHEDULE,
    PROPOSE_TELEMETRY_FIXES_JOB, SUGGEST_FIELD_TYPES_JOB, TUNE_SCANS_JOB,
};
use super::owners::rules::propose_owner_rules;
use super::owners::run::run as propose_store_owners;
use super::record_draft::run_record_drafts_for_project;
use super::scan_tuning::propose_scan_tuning_for_project;
use super::telemetry_fixes::propose_telemetry_fixes_for_project;
use super::unfinished::end_unfinished_changes;
use crate::data_security::data_type_proving::list_proving_project_ids;
use crate::data_security::executor::one_off;
use crate::data_security::exposure::assessment::{Desk, DraftOutcome};
use crate::data_security::exposure::run::{run as assess_exposure, RunOutcome};
use crate::data_security::grouper::Grouper;
use crate::data_security::jobs::{AI_EVALUATE_ISSUE_JOB, ASSESS_EXPOSURE_JOB, GROUP_ISSUES_JOB};
use async_trait::async_trait;
use chrono::Utc;
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::ProjectLlm;
use ou_db_pg::server_products::{ProductKey, ServerProductsSource};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_model_hooks::DashboardUrl;
use ou_runtime::keyed_limiter::{KeyedLimiter, KeyedLimits, KeyedSlot};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// How many jobs ask a model at once on a server, and how many of them one project's. Their queue
/// has room for twice as many. None waits here for a place: it goes back to the queue.
const AT_THE_MODEL: KeyedLimits = KeyedLimits {
    max_running: 50,
    max_running_per_key: 20,
    max_waiting: 0,
    max_waiting_per_key: 0,
    max_wait: Duration::ZERO,
};

/// When a job that found no place looks again.
const LOOKS_AGAIN_AFTER: Duration = Duration::from_secs(30);

/// The jobs [`DataSecurityAiExecutor`] runs, beside [`JOBS_NODE_DID_NOT_HAVE`].
pub const JOBS: [&str; 14] = [
    AI_EVALUATE_ISSUE_JOB,
    ASSESS_EXPOSURE_JOB,
    DECIDE_DATA_TYPES_SCHEDULE,
    DISCOVER_DATA_TYPES_JOB,
    DRAFT_RECORDS_JOB,
    DRAFT_RECORDS_SCHEDULE,
    GROUP_ISSUES_JOB,
    JUDGE_FINDINGS_JOB,
    PROPOSE_OWNER_RULES_JOB,
    PROPOSE_STORE_OWNERS_JOB,
    PROPOSE_STORE_OWNERS_SCHEDULE,
    PROPOSE_TELEMETRY_FIXES_JOB,
    SUGGEST_FIELD_TYPES_JOB,
    TUNE_SCANS_JOB,
];

/// What it does in a job of its own that Node did as it grouped a project's issues.
pub static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 1] = [one_off(NAME_ISSUE_GROUPS_JOB)];

/// Runs [`JOBS`] and [`JOBS_NODE_DID_NOT_HAVE`], asking the project's AI through `llm`.
#[derive(Debug)]
pub struct DataSecurityAiExecutor {
    deps: ExecutorDeps,
    llm: Arc<dyn ProjectLlm>,
    products: ServerProductsSource,
    clouds: Option<Arc<Clouds>>,
    code_tasks: Option<Arc<CodeTaskApiState>>,
    at_the_model: Arc<KeyedLimiter>,
}

impl DataSecurityAiExecutor {
    /// Runs them with `deps`, asking OneUptime AI through `llm`.
    pub fn new(deps: ExecutorDeps, llm: Arc<dyn ProjectLlm>) -> Self {
        // The server says at its start what it refuses in its environment.
        let products = ServerProductsSource::from_env(&deps.env, &mut Vec::new());
        let clouds = Clouds::new(Arc::clone(&deps.env), Some(Arc::clone(&deps.cache)))
            .ok()
            .map(Arc::new);
        Self {
            deps,
            llm,
            products,
            clouds,
            code_tasks: None,
            at_the_model: KeyedLimiter::new(AT_THE_MODEL),
        }
    }

    /// Reaches AWS / Azure / GCP through `clouds` (a test's local fake cloud).
    pub fn with_clouds(mut self, clouds: Arc<Clouds>) -> Self {
        self.clouds = Some(clouds);
        self
    }

    /// Reads repositories, CODEOWNERS, declared code, and enqueues Code tasks through `code_tasks`.
    pub fn with_code_tasks(mut self, code_tasks: Arc<CodeTaskApiState>) -> Self {
        self.code_tasks = Some(code_tasks);
        self
    }

    /// A place for a job that asks the model of `project_id`, for as long as it is held.
    fn place_at_the_model(&self, project_id: Uuid) -> Result<KeyedSlot, HandlerError> {
        let place = self.at_the_model.try_acquire(&project_id.to_string());
        place.ok_or_else(|| HandlerError::NotItsTurn {
            wait: LOOKS_AGAIN_AFTER,
            reason: "as many of these jobs as may wait for OneUptime AI already do".to_string(),
        })
    }

    /// Whether Data Security is switched off on the server: its schedule then has nothing to do.
    async fn is_data_security_off(&self) -> bool {
        self.products
            .off_through(&self.deps.service)
            .await
            .contains_key(&ProductKey::DataSecurity)
    }
}

/// Registers [`DataSecurityAiExecutor`] for each job it runs.
#[cfg(any(test, feature = "testkit"))]
pub fn register_executors(
    registry: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    llm: Arc<dyn ProjectLlm>,
) {
    register_executors_with_code_tasks(registry, deps, llm, None);
}

/// Registers [`DataSecurityAiExecutor`] for each job it runs, with optional [`CodeTaskApiState`].
pub fn register_executors_with_code_tasks(
    registry: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    llm: Arc<dyn ProjectLlm>,
    code_tasks: Option<Arc<CodeTaskApiState>>,
) {
    let mut inner = DataSecurityAiExecutor::new(deps.clone(), llm);
    if let Some(code_tasks) = code_tasks {
        inner = inner.with_code_tasks(code_tasks);
    }
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(inner);
    for job_name in JOBS {
        registry.register_job(job_name, Arc::clone(&executor));
    }
    for spec in &JOBS_NODE_DID_NOT_HAVE {
        registry.register_job(spec.name, Arc::clone(&executor));
    }
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
}

/// The id a job's payload holds under `key` (`readId`).
fn id_in(payload: &Value, key: &str) -> Option<Uuid> {
    let data = payload.get("data").unwrap_or(payload);
    Uuid::parse_str(data.get(key)?.as_str()?.trim()).ok()
}

fn count(records: usize) -> u64 {
    u64::try_from(records).unwrap_or(u64::MAX)
}

/// What a run of `DataSecurity:AssessExposure` did, in the job's words.
fn assessed_summary(security_case_id: Uuid, outcome: &RunOutcome) -> String {
    match (outcome.started, outcome.skipped) {
        (true, _) => {
            let write_up = match (&outcome.ai_skipped, &outcome.drafted) {
                (Some(why), _) => format!("OneUptime AI did not write it up ({})", why.as_str()),
                (None, Some(DraftOutcome::Drafted(parts))) => {
                    format!("OneUptime AI wrote up {} parts", parts.len())
                }
                (None, Some(DraftOutcome::Skipped(why))) => {
                    format!("OneUptime AI wrote none of it ({})", why.as_str())
                }
                (None, None) => "OneUptime AI did not write it up".to_string(),
            };
            format!("Security case {security_case_id}: its exposure assessment started; {write_up}")
        }
        (false, Some(why)) => format!("Security case {security_case_id}: {}", why.as_str()),
        (false, None) => {
            format!("Security case {security_case_id}: its exposure could not be assessed")
        }
    }
}

fn done(records: u64, summary: String) -> JobExecutionResult {
    JobExecutionResult {
        records_processed: records,
        summary,
    }
}

impl DataSecurityAiExecutor {
    async fn execute_issue_and_group_job(
        &self,
        name: &str,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        match name {
            AI_EVALUATE_ISSUE_JOB => {
                let (Some(project_id), Some(issue_id)) = (
                    id_in(&ctx.payload, "projectId"),
                    id_in(&ctx.payload, "dataSecurityIssueId"),
                ) else {
                    return Ok(done(0, "The job names no issue".into()));
                };
                let _place = self.place_at_the_model(project_id)?;
                let evaluation = evaluate_issue(
                    &self.deps,
                    self.llm.as_ref(),
                    self.code_tasks.as_deref(),
                    project_id,
                    issue_id,
                    Utc::now(),
                )
                .await;
                Ok(match evaluation {
                    None => done(
                        0,
                        format!(
                            "Issue {issue_id}: OneUptime AI is off, or the issue is no longer open"
                        ),
                    ),
                    Some(evaluation) => {
                        let what: Vec<String> = evaluation
                            .entries
                            .iter()
                            .map(|entry| {
                                format!("{} {}", entry.work.as_str(), entry.reason.as_str())
                            })
                            .collect();
                        let summary = match evaluation.skip_reason {
                            Some(reason) if what.is_empty() => {
                                format!("Issue {issue_id}: {}", reason.as_str())
                            }
                            _ => format!("Issue {issue_id}: {}", what.join(", ")),
                        };
                        done(u64::from(evaluation.did_act), summary)
                    }
                })
            }
            ASSESS_EXPOSURE_JOB => {
                let (Some(project_id), Some(security_case_id), Some(issue_id)) = (
                    id_in(&ctx.payload, "projectId"),
                    id_in(&ctx.payload, "securityCaseId"),
                    id_in(&ctx.payload, "dataSecurityIssueId"),
                ) else {
                    return Ok(done(0, "The job names no security case".into()));
                };
                let dashboard = DashboardUrl::from_env(&self.deps.env);
                let previous = self.deps.env.previous_encryption_secret();
                let desk = Desk {
                    service: self.deps.service.as_ref(),
                    pool: &self.deps.pool,
                    clickhouse: self.deps.clickhouse.as_ref(),
                    dashboard: &dashboard,
                    clouds: self.clouds.as_deref(),
                    secrets: (self.deps.service.encryption_secret(), previous.as_deref()),
                    project_id,
                    now: Utc::now(),
                };
                let outcome =
                    assess_exposure(&desk, self.llm.as_ref(), security_case_id, issue_id).await;
                Ok(done(
                    u64::from(outcome.started),
                    assessed_summary(security_case_id, &outcome),
                ))
            }
            GROUP_ISSUES_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let grouper = Grouper {
                    service: &self.deps.service,
                    pool: &self.deps.pool,
                    clickhouse: self.deps.clickhouse.as_ref(),
                    code_tasks: self.code_tasks.as_deref(),
                };
                let now = Utc::now();
                let outcome = grouper
                    .group_project(project_id, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                let proven = prove_for_project(&self.deps.pool, project_id, now).await;
                let ProposedInTurn { proposed, left } = propose_in_turn(
                    &self.deps,
                    self.code_tasks.as_deref(),
                    self.clouds.as_deref(),
                    project_id,
                    &outcome,
                    now,
                    &ctx.deadline,
                )
                .await;
                let unnamed = UnnamedGroups::read(&self.deps.pool, project_id)
                    .await
                    .count();
                if unnamed > 0 {
                    queue_group_naming(&self.deps.pool, project_id).await;
                }
                Ok(done(
                    count(outcome.open_groups),
                    format!(
                        "Project {project_id}: {} open groups, {} made, {} changed, {} deleted, {} issues moved, {proven} proven, {unnamed} to be named, {proposed} proposed, {left} left for the next run",
                        outcome.open_groups,
                        outcome.created,
                        outcome.updated,
                        outcome.deleted,
                        outcome.issues_moved
                    ),
                ))
            }
            NAME_ISSUE_GROUPS_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let _place = self.place_at_the_model(project_id)?;
                let unnamed = UnnamedGroups::read(&self.deps.pool, project_id).await;
                let asked = unnamed
                    .name(
                        &self.deps,
                        self.llm.as_ref(),
                        project_id,
                        Utc::now(),
                        &ctx.deadline,
                    )
                    .await;
                Ok(done(
                    count(asked),
                    format!(
                        "Project {project_id}: {asked} groups named, {} left for the next run",
                        unnamed.count() - asked
                    ),
                ))
            }
            other => Err(HandlerError::Failed(format!(
                "{other} is no job of Data Security's OneUptime AI"
            ))),
        }
    }

    async fn execute_schedule_job(
        &self,
        name: &str,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if self.is_data_security_off().await {
            return Ok(done(0, "Data Security is off".into()));
        }
        let failed = |error: sqlx::Error| HandlerError::caused_by(&error);
        let mut ended = 0usize;
        let projects = match name {
            DECIDE_DATA_TYPES_SCHEDULE => {
                ended = end_unfinished_changes(&self.deps, Utc::now())
                    .await
                    .map_err(failed)?;
                list_proving_project_ids(&self.deps.pool)
                    .await
                    .map_err(failed)?
            }
            _ => automatic_ai_projects(&self.deps.pool)
                .await
                .map_err(failed)?,
        };
        let mut queued = 0usize;
        for project_id in projects {
            if ctx.deadline.has_passed() {
                break;
            }
            let did_queue = match name {
                PROPOSE_STORE_OWNERS_SCHEDULE => {
                    queue_store_owner_proposals(&self.deps.pool, project_id, None).await
                }
                DRAFT_RECORDS_SCHEDULE => queue_record_drafting(&self.deps.pool, project_id).await,
                DECIDE_DATA_TYPES_SCHEDULE => {
                    queue_data_type_discovery(&self.deps.pool, project_id).await
                }
                _ => false,
            };
            queued += usize::from(did_queue);
        }
        let summary = match name {
            PROPOSE_STORE_OWNERS_SCHEDULE => {
                format!("Queued OneUptime AI's owners for the stores of {queued} projects")
            }
            DRAFT_RECORDS_SCHEDULE => {
                format!("Queued OneUptime AI's record drafts for {queued} projects")
            }
            _ => format!("Queued custom data type decisions for {queued} projects, and ended {ended} changes nobody works on any more"),
        };
        Ok(done(count(queued + ended), summary))
    }

    async fn execute_project_and_store_job(
        &self,
        name: &str,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        match name {
            PROPOSE_STORE_OWNERS_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let _place = self.place_at_the_model(project_id)?;
                let outcome = propose_store_owners(
                    &self.deps,
                    self.llm.as_ref(),
                    self.code_tasks.as_deref(),
                    project_id,
                    id_in(&ctx.payload, "cloudConnectionId"),
                    Utc::now(),
                )
                .await;
                Ok(done(
                    count(outcome.issues_queued + outcome.stores_proposed),
                    match outcome.skipped {
                        Some(why) => format!("Project {project_id}: {why}"),
                        None => format!(
                            "Project {project_id}: {} issues handed to OneUptime AI, owners proposed for {} stores",
                            outcome.issues_queued, outcome.stores_proposed
                        ),
                    },
                ))
            }
            PROPOSE_OWNER_RULES_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let proposed = propose_owner_rules(&self.deps, project_id, Utc::now()).await;
                Ok(done(
                    count(proposed),
                    format!("Project {project_id}: {proposed} owner rules proposed"),
                ))
            }
            DRAFT_RECORDS_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let _place = self.place_at_the_model(project_id)?;
                let outcome = run_record_drafts_for_project(
                    &self.deps,
                    self.llm.as_ref(),
                    self.code_tasks.as_deref(),
                    project_id,
                    Utc::now(),
                )
                .await;
                Ok(done(
                    count(outcome.stores_drafted),
                    match outcome.skipped {
                        Some(why) => format!("Project {project_id}: {why}"),
                        None => format!(
                            "Project {project_id}: asked OneUptime AI about {} stores, drafted {}",
                            outcome.stores_asked, outcome.stores_drafted
                        ),
                    },
                ))
            }
            DISCOVER_DATA_TYPES_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let _place = self.place_at_the_model(project_id)?;
                let outcome = discover_data_types_for_project(
                    &self.deps,
                    self.llm.as_ref(),
                    project_id,
                    Utc::now(),
                )
                .await;
                Ok(done(
                    count(outcome.decided + outcome.drafted + outcome.dropped),
                    format!(
                        "Project {project_id}: {} decided, {} drafted, {} dropped",
                        outcome.decided, outcome.drafted, outcome.dropped
                    ),
                ))
            }
            SUGGEST_FIELD_TYPES_JOB => {
                let (Some(project_id), Some(data_store_id)) = (
                    id_in(&ctx.payload, "projectId"),
                    id_in(&ctx.payload, "dataStoreId"),
                ) else {
                    return Ok(done(0, "The job names no store".into()));
                };
                let _place = self.place_at_the_model(project_id)?;
                let outcome = suggest_fields_for_store(
                    &self.deps.service,
                    &self.deps.pool,
                    self.llm.as_ref(),
                    project_id,
                    data_store_id,
                    Utc::now(),
                )
                .await;
                Ok(done(
                    outcome.written + outcome.removed,
                    format!(
                        "Store {data_store_id}: asked {}, wrote {}, removed {}",
                        outcome.asked, outcome.written, outcome.removed
                    ),
                ))
            }
            JUDGE_FINDINGS_JOB => {
                let (Some(project_id), Some(data_store_id)) = (
                    id_in(&ctx.payload, "projectId"),
                    id_in(&ctx.payload, "dataStoreId"),
                ) else {
                    return Ok(done(0, "The job names no store".into()));
                };
                let _place = self.place_at_the_model(project_id)?;
                let outcome = judge_findings_for_store(
                    &self.deps,
                    self.llm.as_ref(),
                    project_id,
                    data_store_id,
                    Utc::now(),
                )
                .await;
                Ok(done(
                    count(outcome.judged + outcome.confirmed_on_its_own),
                    format!(
                        "Store {data_store_id}: {} waiting, {} judged, {} unchanged, {} confirmed",
                        outcome.waiting,
                        outcome.judged,
                        outcome.unchanged,
                        outcome.confirmed_on_its_own
                    ),
                ))
            }
            TUNE_SCANS_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let outcome =
                    propose_scan_tuning_for_project(&self.deps, project_id, Utc::now()).await;
                Ok(done(
                    count(outcome.types_proposed + outcome.exclusions_proposed),
                    match outcome.skipped {
                        Some(why) => format!("Project {project_id}: {why}"),
                        None => format!(
                            "Project {project_id}: {} data types to turn off, {} exclusions proposed",
                            outcome.types_proposed, outcome.exclusions_proposed
                        ),
                    },
                ))
            }
            PROPOSE_TELEMETRY_FIXES_JOB => {
                let Some(project_id) = id_in(&ctx.payload, "projectId") else {
                    return Ok(done(0, "The job names no project".into()));
                };
                let ProposedInTurn { proposed, left } = propose_telemetry_fixes_for_project(
                    &self.deps,
                    self.deps.clickhouse.as_ref(),
                    self.code_tasks.as_deref(),
                    project_id,
                    Utc::now(),
                    &ctx.deadline,
                )
                .await;
                Ok(done(
                    count(proposed),
                    format!(
                        "Project {project_id}: {proposed} telemetry fixes proposed, {left} services left for the next run"
                    ),
                ))
            }
            other => Err(HandlerError::Failed(format!(
                "{other} is no job of Data Security's OneUptime AI"
            ))),
        }
    }
}

#[async_trait]
impl DomainJobExecutor for DataSecurityAiExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        match spec.name {
            AI_EVALUATE_ISSUE_JOB
            | ASSESS_EXPOSURE_JOB
            | GROUP_ISSUES_JOB
            | NAME_ISSUE_GROUPS_JOB => self.execute_issue_and_group_job(spec.name, ctx).await,
            PROPOSE_STORE_OWNERS_SCHEDULE | DRAFT_RECORDS_SCHEDULE | DECIDE_DATA_TYPES_SCHEDULE => {
                self.execute_schedule_job(spec.name, ctx).await
            }
            _ => self.execute_project_and_store_job(spec.name, ctx).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::exposure::assessment::DraftSkip;
    use crate::data_security::exposure::run::{RunAiSkip, RunSkip};
    use crate::data_security::exposure::stored::DraftPart;

    #[test]
    fn the_job_says_what_its_run_did() {
        let case = Uuid::nil();
        let started = |ai_skipped, drafted| RunOutcome {
            started: true,
            skipped: None,
            ai_skipped,
            drafted,
        };
        assert_eq!(
            assessed_summary(case, &started(Some(RunAiSkip::AiOff), None)),
            format!("Security case {case}: its exposure assessment started; OneUptime AI did not write it up (ai-off)")
        );
        assert_eq!(
            assessed_summary(
                case,
                &started(
                    None,
                    Some(DraftOutcome::Drafted(vec![
                        DraftPart::Explanation,
                        DraftPart::RegulatorNotice
                    ]))
                )
            ),
            format!("Security case {case}: its exposure assessment started; OneUptime AI wrote up 2 parts")
        );
        assert_eq!(
            assessed_summary(
                case,
                &started(None, Some(DraftOutcome::Skipped(DraftSkip::NoLlmProvider)))
            ),
            format!("Security case {case}: its exposure assessment started; OneUptime AI wrote none of it (no-llm-provider)")
        );
        assert_eq!(
            assessed_summary(
                case,
                &RunOutcome {
                    skipped: Some(RunSkip::AlreadyAssessed),
                    ..RunOutcome::default()
                }
            ),
            format!("Security case {case}: already-assessed")
        );
        assert_eq!(
            assessed_summary(case, &RunOutcome::default()),
            format!("Security case {case}: its exposure could not be assessed")
        );
    }
}
