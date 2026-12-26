//! AI executors, LLM connection reads, PR sync/verification, and live AI investigation consumer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_ai::code_fix::code_host_run_reply::CodeHostRunOutcomeSweep;
use ou_ai::code_fix::fix_production::verifier::FixProductionVerifier;
use ou_ai::code_fix::github_deliveries::GitHubDeliveries;
use ou_ai::code_fix::github_run_outcome_sweep::GitHubRunOutcomeSweep;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_fix::pull_request_sync::PullRequestSync;
use ou_ai::governance::MAX_AI_RUN_TIME_LIMIT_IN_MINUTES;
use ou_ai::llm_connections::chat_import::ChatSpanImporter;
use ou_ai::llm_connections::read::LLM_CONNECTION_PULL_DUE_JOB;
use ou_ai::run_queue::begin_elsewhere;
use ou_ai::security_case_runs::SecurityCaseRun;
use ou_ai::{execute_queued_ai_run, ProjectLlm};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::PgService;
use ou_domain_incidents::postmortem_drafts::PostmortemDrafter;
use ou_domain_platform::security_case_ai_runs::{run_security_case, CaseRunServices};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::consumers::ai_investigation::{
    hand_back_ai_run, AI_INVESTIGATION_HANDLER_NAME, RUN_AI_INVESTIGATION_JOB_NAME,
};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::WorkerRuntime;
use serde_json::Value;
use sqlx::{PgPool, Row};
use tokio::sync::watch;
use uuid::Uuid;

use crate::features::Composition;

// ============================================================================
// #14463: Adaptive Autonomy Policy Executor & Live AIInvestigation Consumer
// ============================================================================

/// `AIAgent:ReportGitHubRunOutcomes`: each finished run started from GitHub answered in its
/// thread (`ou_ai::code_fix::github_run_outcome_sweep`), then each started from a comment on
/// GitLab, Forgejo or Gitea (`ou_ai::code_fix::code_host_run_reply`). A run it could not
/// answer is counted as a failure of the tick and left to the next one.
#[derive(Debug)]
pub(super) struct GitHubRunOutcomesExecutor {
    pub(super) sweep: GitHubRunOutcomeSweep,
    /// The runs started on GitLab, Forgejo and Gitea, answered the same way.
    pub(super) code_hosts: CodeHostRunOutcomeSweep,
}

#[async_trait]
impl DomainJobExecutor for GitHubRunOutcomesExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deadline = ctx.deadline.clone();
        let keep_going = move || !deadline.has_passed();
        let report = self
            .sweep
            .sweep_once(Utc::now(), &keep_going)
            .await
            .map_err(|error| {
                HandlerError::Failed(format!(
                    "The GitHub runs owed an answer could not be read: {error}"
                ))
            })?;
        if report.failed > 0 {
            ctx.report.partial(
                "GitHub runs",
                report.failed,
                report.handled() - report.failed,
                report.first_error.clone(),
            );
        }
        let on_code_hosts = self
            .code_hosts
            .sweep_once(Utc::now(), &keep_going)
            .await
            .map_err(|error| {
                HandlerError::Failed(format!(
                    "The GitLab, Forgejo and Gitea runs owed an answer could not be read: {error}"
                ))
            })?;
        if on_code_hosts.failed > 0 {
            ctx.report.partial(
                "GitLab, Forgejo and Gitea runs",
                on_code_hosts.failed,
                on_code_hosts.handled() - on_code_hosts.failed,
                on_code_hosts.first_error.clone(),
            );
        }
        Ok(JobExecutionResult {
            records_processed: report.handled() + on_code_hosts.handled(),
            summary: format!(
                "{}: {}; {}",
                spec.name,
                report.summary(),
                on_code_hosts.summary()
            ),
        })
    }
}

/// `AIAgent:RevokeMintedRepositoryTokens`: every token GitLab made for a code fix's run
/// that the run no longer needs - it ended, went back to the queue, passed to another
/// worker, or is gone - revoked on GitLab, and marked revoked only when GitLab confirmed
/// (`ou_code_host::minted_tokens`). A token GitLab did not revoke is asked about again a
/// few minutes later.
#[derive(Debug)]
pub(super) struct RevokeMintedTokensExecutor {
    pub(super) code_hosts: CodeHosts,
}

#[async_trait]
impl DomainJobExecutor for RevokeMintedTokensExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let revoked = self
            .code_hosts
            .minted_tokens()
            .try_revoke_ended(Utc::now())
            .await
            .map_err(|error| {
                HandlerError::Failed(format!(
                    "The tokens code fixes were handed could not be read: {error}"
                ))
            })?;
        Ok(JobExecutionResult {
            records_processed: u64::try_from(revoked).unwrap_or(u64::MAX),
            summary: format!("{}: {revoked} token(s) revoked or found ended", spec.name),
        })
    }
}

/// The jobs of the queue of OneUptime AI's runs (#14466).
pub(super) const AI_RUN_QUEUE_JOBS: [&str; 4] = [
    "AIChat:InvestigateAfterDailyLimitReset",
    "AIChat:InvestigateAfterRuleWait",
    "AIChat:ProcessQueuedInvestigations",
    "AIChat:TimeoutStuckRuns",
];

/// The queue of OneUptime AI's runs, every minute: due runs are sent to the workers and late
/// ones expire, runs whose server or Runner went silent are tried again or ended, and the
/// records that waited - for an AI rule's wait, or for the project's daily limit - are
/// investigated after the checks a new one gets (`ou_ai::run_queue`,
/// `ou_ai::investigation_start`). The postmortem drafts resolved incidents wait for are
/// written beside it.
#[derive(Debug)]
pub(super) struct AiRunQueueExecutor {
    pub(super) pool: PgPool,
    pub(super) project_llm: Arc<dyn ProjectLlm>,
    pub(super) server_products: ServerProducts,
    pub(super) drafter: Arc<PostmortemDrafter>,
    /// Whether this server is writing drafts now.
    pub(super) is_drafting: Arc<AtomicBool>,
}

impl AiRunQueueExecutor {
    /// Writes the postmortem drafts that are due, without keeping the queue waiting for the
    /// model: one batch at a time on this server, and each draft by one server.
    async fn write_postmortem_drafts(&self) {
        let is_off = self
            .server_products
            .off_reason_of_server_work(ProductKey::Incidents)
            .await
            .is_some();
        if is_off || self.is_drafting.swap(true, Ordering::SeqCst) {
            return;
        }
        let drafter = Arc::clone(&self.drafter);
        let is_drafting = Arc::clone(&self.is_drafting);
        tokio::spawn(async move {
            if let Err(error) = drafter.write_wanted().await {
                tracing::error!("AI: could not write the postmortem drafts: {error}");
            }
            is_drafting.store(false, Ordering::SeqCst);
        });
    }
}

#[async_trait]
impl DomainJobExecutor for AiRunQueueExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let starter = ou_ai::InvestigationStarter {
            pool: &self.pool,
            project_llm: Some(self.project_llm.as_ref()),
            server_products: Some(&self.server_products),
        };
        let done = match spec.name {
            "AIChat:TimeoutStuckRuns" => {
                let now = Utc::now();
                let silent_since =
                    now - ChronoDuration::minutes(ou_ai::run_queue::HEARTBEAT_TIMEOUT_MINUTES);
                // A code fix's Runner settles on its own terms: a branch may be pushed.
                let code_fixes = ou_workers::executors::code_fix_queue::settle_stale_runs(
                    &self.pool,
                    now,
                    silent_since,
                )
                .await?;
                ou_ai::settle_stale_runs(&self.pool)
                    .await
                    .map(|settled| settled + code_fixes)
            }
            "AIChat:ProcessQueuedInvestigations" => {
                self.write_postmortem_drafts().await;
                ou_ai::process_queued_runs(&self.pool).await
            }
            "AIChat:InvestigateAfterRuleWait" => ou_ai::end_rule_waits(&starter).await,
            "AIChat:InvestigateAfterDailyLimitReset" => {
                ou_ai::catch_up_after_daily_limit(&starter).await
            }
            other => Err(format!("{other} is no job of the AI run queue.")),
        }
        .map_err(HandlerError::Failed)?;
        Ok(JobExecutionResult {
            records_processed: done,
            summary: format!("{}: {done} record(s)", spec.name),
        })
    }
}

/// Catalog job name of AI Insights' scan (#14466 finding 6).
pub const AI_INSIGHT_SCAN_JOB_NAME: &str = "AIInsight:ScanForInsights";

/// How near its deadline the scan starts no further project (Node's
/// `INSIGHT_SCAN_START_RESERVE_IN_MS`).
pub(super) const AI_INSIGHT_SCAN_START_RESERVE_MS: u64 = 2 * 60 * 1000;

/// `AIInsight:ScanForInsights`: AI Insights' scan (`ou_ai::insight_scan`), in place of
/// `ou-workers`', which cannot reach `ou-ai`.
#[derive(Debug, Clone)]
pub struct AiInsightScanExecutor {
    /// The scan.
    pub scanner: ou_ai::insight_scan::InsightScanner,
}

#[async_trait]
impl DomainJobExecutor for AiInsightScanExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deadline = ctx.deadline.clone();
        let out_of_time = move || {
            deadline.has_passed()
                || deadline
                    .remaining_ms(Utc::now())
                    .is_some_and(|remaining| remaining < AI_INSIGHT_SCAN_START_RESERVE_MS)
        };
        let summary = self.scanner.scan_all_projects(&out_of_time).await;
        let text = match &summary.skipped {
            Some(reason) => format!("{}: nothing scanned: {reason}", spec.name),
            None => format!(
                "{}: scanned {} projects{}; created {}, refreshed {}, routed {}, triages started {}, pull requests opened {}, suppressed {}, dropped by the cap {}",
                spec.name,
                summary.projects_scanned,
                if summary.stopped_early {
                    " (out of time, the next run carries on)"
                } else {
                    ""
                },
                summary.created,
                summary.refreshed,
                summary.routed,
                summary.triages,
                summary.fixes,
                summary.suppressed,
                summary.dropped_by_cap
            ),
        };
        Ok(JobExecutionResult {
            records_processed: summary.created + summary.refreshed,
            summary: text,
        })
    }
}

/// `LlmObservability:PullDueConnections` and `LlmObservability:PullConnection`: the reads of the
/// projects' AI provider accounts (`ou_ai::llm_connections::read`, Node's
/// `LlmConnectionScheduler` and `LlmConnectionPullRunner`), in place of `ou-workers`', which
/// cannot reach `ou-ai`'s connectors.
#[derive(Clone)]
pub struct LlmConnectionReadsExecutor {
    /// The database.
    pub pool: PgPool,
    /// The model service credentials are decrypted, and telemetry services made, through.
    pub service: Arc<PgService>,
    /// The metric table's database.
    pub clickhouse: ClickHouseClient,
    /// The shared cache the metric catalog's fences are kept in.
    pub valkey: Option<Arc<ou_cache::ValkeyCacheBackend>>,
    /// What providers are asked through: the egress guard.
    pub transport: Arc<dyn ou_ai::llm_connections::ConnectorTransport>,
    /// Where company AI tools' conversations are kept: the trace ingest.
    pub chat_importer: Option<Arc<dyn ChatSpanImporter>>,
    /// Whether the installation turned telemetry ingestion off.
    pub telemetry_ingestion_disabled: bool,
}

impl std::fmt::Debug for LlmConnectionReadsExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlmConnectionReadsExecutor")
            .field(
                "telemetry_ingestion_disabled",
                &self.telemetry_ingestion_disabled,
            )
            .field("imports_chats", &self.chat_importer.is_some())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl DomainJobExecutor for LlmConnectionReadsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if spec.name == LLM_CONNECTION_PULL_DUE_JOB {
            let deadline = ctx.deadline.clone();
            let out_of_time = move || deadline.has_passed();
            let queued = ou_ai::llm_connections::read::enqueue_due_reads(
                &self.pool,
                Utc::now(),
                &out_of_time,
            )
            .await
            .map_err(HandlerError::Failed)?;
            // Once after an upgrade, when the reads are queued.
            ou_ai::llm_connections::gone_tools::list_services_of_gone_tools(
                &self.pool,
                &self.clickhouse,
                &out_of_time,
            )
            .await
            .map_err(HandlerError::Failed)?;
            return Ok(JobExecutionResult {
                records_processed: queued,
                summary: format!("{}: queued {queued} AI connection read(s)", spec.name),
            });
        }
        let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let connection_id = ["connectionId", "llmObservabilityConnectionId"]
            .iter()
            .find_map(|key| data.get(*key).and_then(Value::as_str))
            .and_then(|id| Uuid::parse_str(id.trim()).ok())
            .ok_or_else(|| {
                HandlerError::Failed(format!("{} names no connection to read", spec.name))
            })?;
        let stores = ou_ai::llm_connections::read::ReadStores {
            pool: &self.pool,
            service: self.service.as_ref(),
            clickhouse: Some(&self.clickhouse),
            valkey: self.valkey.as_deref(),
            transport: self.transport.as_ref(),
            chat_importer: self.chat_importer.as_deref(),
            telemetry_ingestion_disabled: self.telemetry_ingestion_disabled,
        };
        let outcome =
            ou_ai::llm_connections::read::read_connection(&stores, connection_id, Utc::now()).await;
        Ok(JobExecutionResult {
            records_processed: u64::from(
                outcome.status == ou_ai::llm_connections::read::ReadStatus::Success,
            ),
            summary: match outcome.error {
                Some(error) => format!(
                    "{}: {connection_id} {}: {error}",
                    spec.name,
                    outcome.status.as_str()
                ),
                None => format!("{}: {connection_id} {}", spec.name, outcome.status.as_str()),
            },
        })
    }
}

/// What `AIAgent:SyncPullRequestStates` reads OneUptime AI's pull requests with (#14464):
/// GitHub's as the server's GitHub App, when one is configured (`GITHUB_APP_ID`,
/// `GITHUB_APP_PRIVATE_KEY`); GitLab's, Forgejo's and Gitea's through each repository's
/// connection, behind the egress guard the code fixes' pull requests are opened through. The
/// failing CI of one still open is repaired, within the day's AI limits as `ai_service` counts
/// them.
pub(super) fn pull_request_sync(
    composition: &Composition,
    ai_service: Arc<ou_ai::AiService>,
) -> PullRequestSync {
    let env = &composition.env;
    let mut warnings = Vec::new();
    let block_private = crate::features::code_hosts_block_private_addresses(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let mut sync = PullRequestSync::new(
        composition.datastores.postgres.clone(),
        composition.database.service(),
        composition.datastores.cache_backend(),
    )
    .with_code_hosts(CodeHosts::guarded(
        composition.database.service(),
        block_private,
    ))
    // Where the GitHub App's webhooks arrive, its pull requests are read once a day.
    .with_deliveries(GitHubDeliveries::new(
        composition.datastores.cache_backend(),
    ))
    .with_ci_repairs(crate::code_webhooks::ci_repairs(
        env,
        &composition.datastores,
        &composition.database,
        composition.datastores.atomic_cache(),
        Some(ai_service),
        crate::ai_events::publisher_for_jobs(&composition.config, env, &composition.datastores),
    ));
    let github_app = crate::features::github_app(env).map(Arc::new);
    // What a merged or closed pull request teaches its repository is kept in the shared cache.
    sync = sync.with_lessons(
        ou_ai::code_fix::lessons::capture::LessonCapture::new(
            ou_ai::code_fix::lessons::store::LessonStore::new(
                composition.datastores.cache_backend(),
            ),
            composition.datastores.postgres.clone(),
            composition.database.service(),
        )
        .with_github_app(github_app.clone())
        .with_code_hosts(Some(CodeHosts::guarded(
            composition.database.service(),
            block_private,
        ))),
    );
    if let Some(github_app) = github_app {
        sync = sync.with_github_app(github_app);
    }
    sync
}

/// The production checks of merged AI fixes, comparing commits on GitHub as the OneUptime
/// GitHub App and on the other hosts through `code_hosts`, measuring a profile fix's function
/// with `profiles` (the Profiler's reads, as OneUptime), keeping a regressed fix's lesson in the
/// shared cache, and announcing a decided fix where MCP is served.
pub(super) fn fix_production_verifier(
    composition: &Composition,
    code_hosts: CodeHosts,
    profiles: Arc<dyn ou_ai::code_task::telemetry::TelemetryReads>,
) -> FixProductionVerifier {
    let mut verifier = FixProductionVerifier::new(
        composition.datastores.postgres.clone(),
        composition.database.service(),
        composition.datastores.clickhouse.clone(),
    )
    .with_code_hosts(code_hosts)
    .with_profiles(profiles)
    .with_lessons(ou_ai::code_fix::lessons::capture::LessonCapture::new(
        ou_ai::code_fix::lessons::store::LessonStore::new(composition.datastores.cache_backend()),
        composition.datastores.postgres.clone(),
        composition.database.service(),
    ))
    .with_publisher(crate::ai_events::publisher_for_jobs(
        &composition.config,
        &composition.env,
        &composition.datastores,
    ))
    // A regressed fix's demotion is kept where the Closed Loop page reads it, and a verdict
    // comment is written once for every replica, linking into the Dashboard.
    .with_cache(composition.datastores.cache_backend())
    .with_atomic_cache(composition.datastores.atomic_cache())
    .with_dashboard_url(format!("{}/dashboard", composition.config.base_url()))
    .with_data_security(crate::database::data_security_fix_verifier(
        &composition.env,
        &composition.database.service(),
        &composition.datastores,
        &composition.database.emitters().realtime,
        &composition.config.base_url(),
    ));
    if let Some(github_app) = crate::features::github_app(&composition.env) {
        verifier = verifier.with_github_app(Arc::new(github_app));
    }
    verifier
}

/// `AIAgent:VerifyFixesInProduction`: whether merged AI fixes worked in production
/// ([`ou_ai::code_fix::fix_production::verifier`]).
#[derive(Debug)]
pub(super) struct VerifyFixesInProductionExecutor {
    pub(super) verifier: FixProductionVerifier,
}

#[async_trait]
impl DomainJobExecutor for VerifyFixesInProductionExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let report = self
            .verifier
            .verify_all(&|| ctx.deadline.has_passed())
            .await
            .map_err(|error| HandlerError::Failed(error.to_string()))?;
        Ok(JobExecutionResult {
            records_processed: u64::try_from(report.checked).unwrap_or(u64::MAX),
            summary: report.summary(),
        })
    }
}

/// `AIAgent:SyncPullRequestStates`: OneUptime AI's pull requests followed on their hosts
/// until they are merged or closed ([`ou_ai::code_fix::pull_request_sync`]).
#[derive(Debug)]
pub(super) struct SyncPullRequestStatesExecutor {
    pub(super) sync: PullRequestSync,
}

#[async_trait]
impl DomainJobExecutor for SyncPullRequestStatesExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let report = self
            .sync
            .run(&ctx.deadline)
            .await
            .map_err(|error| HandlerError::Failed(error.to_string()))?;
        Ok(JobExecutionResult {
            records_processed: u64::try_from(report.read).unwrap_or(u64::MAX),
            summary: report.summary(),
        })
    }
}

/// The longest one job may be at a run. A run ends by its own time limit, which a project may set
/// to a day, and then posts what it found: this only ends a job that would never end by itself.
/// The queue's lock is no such limit, as the worker renews it for as long as it works.
const RUN_JOB_TIMEOUT_MS: u64 = 2 * MAX_AI_RUN_TIME_LIMIT_IN_MINUTES * 60 * 1_000;

/// Registers the live `ou-ai`-backed `AIInvestigation` / `RunAIInvestigation`
/// queue consumer on `runtime.dictionary()`, overriding `ou-workers`'s
/// placeholder stub while preserving atomic claim, subject-lane exclusion and
/// graceful shutdown hand-back (`#14463` Finding 1). A security case's runs
/// go to `ou_domain_platform::security_case_ai_runs`.
pub fn register_live_ai_investigation_consumer(
    runtime: &WorkerRuntime,
    services: CaseRunServices,
    server_products: Option<ServerProducts>,
) {
    let consumer: Arc<dyn WorkerJobHandler> = Arc::new(LiveAiInvestigationConsumer {
        pool: services.runs.pool.clone(),
        services,
        server_products,
        shutdown_begun: runtime.shutdown_begun(),
    });
    let dict = runtime.dictionary();
    for name in [AI_INVESTIGATION_HANDLER_NAME, RUN_AI_INVESTIGATION_JOB_NAME] {
        dict.register_handler(name, Some(RUN_JOB_TIMEOUT_MS), Arc::clone(&consumer));
    }
    runtime.also_work(QueueName::AIInvestigation);
}

struct LiveAiInvestigationConsumer {
    pool: PgPool,
    /// What a run works with: every model call through the project's AI service (#14462), its
    /// project's limits per run and its own MCP servers (#14466), and the server's stores.
    services: CaseRunServices,
    /// The products switched off on this server: a run that works on one waits.
    server_products: Option<ServerProducts>,
    shutdown_begun: watch::Receiver<bool>,
}

impl LiveAiInvestigationConsumer {
    /// Ends once the server shuts down and has handed the run back, for another server to begin it
    /// anew. It never ends for a run that is no longer at work then: nobody else takes that one
    /// up, so its last steps go on beside this (its report is posted, the rules that waited for it
    /// are asked), for as long as the shutdown waits for the jobs that run. Nor does it for one
    /// that is not handed back.
    async fn handed_back_on_shutdown(&self, run: &ClaimedRun) {
        let mut shutdown_begun = self.shutdown_begun.clone();
        let _ = shutdown_begun.wait_for(|has_begun| *has_begun).await;
        match hand_back_ai_run(&self.pool, run.id, run.attempt, &run.run_type).await {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => {
                tracing::error!(run_id = %run.id, "AI: could not hand a run back as the server shuts down: {error}");
            }
        }
        std::future::pending().await
    }

    /// Hands back a run of which nothing is at work here.
    async fn hand_back_idle(&self, run: &ClaimedRun) -> Result<(), HandlerError> {
        if hand_back_ai_run(&self.pool, run.id, run.attempt, &run.run_type).await? {
            self.begin_elsewhere(run).await;
        }
        Ok(())
    }

    /// Lets another server take up a run that was handed back.
    async fn begin_elsewhere(&self, run: &ClaimedRun) {
        begin_elsewhere(
            &self.pool,
            run.id,
            run.project_id,
            &run.run_type,
            run.attempt,
        )
        .await;
    }
}

/// A run this server claimed.
struct ClaimedRun {
    id: Uuid,
    project_id: Uuid,
    run_type: String,
    /// Which claim of it this is.
    attempt: i32,
}

impl std::fmt::Debug for LiveAiInvestigationConsumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveAiInvestigationConsumer")
            .field("has_clickhouse", &self.services.runs.clickhouse.is_some())
            .finish_non_exhaustive()
    }
}

fn unwrap_ai_job_data(payload: &Value) -> &Value {
    if payload.get("jobName").is_some() {
        if let Some(inner) = payload.get("data").filter(|v| v.is_object()) {
            return inner;
        }
    }
    payload
}

async fn has_active_ai_subject_lane_run(
    pool: &PgPool,
    exclude_run_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    security_case_id: Option<Uuid>,
    insight_id: Option<Uuid>,
) -> Result<bool, HandlerError> {
    if incident_id.is_none()
        && alert_id.is_none()
        && security_case_id.is_none()
        && insight_id.is_none()
    {
        return Ok(false);
    }

    let active: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1
               FROM "AIRun"
               WHERE "deletedAt" IS NULL
                 AND "_id" <> $1
                 AND "status" = 'Running'
                 AND (
                     ($2::uuid IS NOT NULL AND "triggeredByIncidentId" = $2)
                     OR ($3::uuid IS NOT NULL AND "triggeredByAlertId" = $3)
                     OR ($4::uuid IS NOT NULL AND "triggeredBySecurityCaseId" = $4)
                     OR ($5::uuid IS NOT NULL AND "triggeredByAiInsightId" = $5)
                 )
           )"#,
    )
    .bind(exclude_run_id)
    .bind(incident_id)
    .bind(alert_id)
    .bind(security_case_id)
    .bind(insight_id)
    .fetch_one(pool)
    .await
    .map_err(|e| HandlerError::Failed(e.to_string()))?;
    Ok(active)
}

#[async_trait]
impl WorkerJobHandler for LiveAiInvestigationConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = unwrap_ai_job_data(&ctx.payload);
        let run_id = data
            .get("runId")
            .or_else(|| data.get("aiRunId"))
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        let project_id_hint = data
            .get("projectId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());

        if run_id.is_none() {
            tracing::error!("AI: dropping an AIInvestigation job that names no run.");
            return Ok(());
        }

        // A worker already shutting down claims nothing so another replica takes it.
        if *self.shutdown_begun.borrow() {
            return Ok(());
        }

        if let Some(rid) = run_id {
            let Some(queued) = ou_ai::QueuedAiRun::load(&self.pool, rid)
                .await
                .map_err(|e| HandlerError::Failed(e.to_string()))?
            else {
                return Ok(());
            };

            if has_active_ai_subject_lane_run(
                &self.pool,
                rid,
                queued.incident_id,
                queued.alert_id,
                queued.security_case_id,
                queued.insight_id,
            )
            .await?
            {
                tracing::debug!(
                    %rid,
                    "AI: leaving run Queued because another run is already Running on its subject lane"
                );
                return Ok(());
            }

            // The claim gates (#14466): a product switched off on the server, the lane's cap on
            // runs at once, the lane's daily budget and the project's own daily AI limit. A run
            // that must wait stays Queued; the poller sends it again, and expires what never
            // fits.
            match ou_ai::queued_run_must_wait(
                &self.pool,
                self.server_products.as_ref(),
                self.services.runs.project_llm.as_ref(),
                &queued,
            )
            .await
            {
                Ok(None) => {}
                Ok(Some(reason)) => {
                    tracing::debug!(%rid, %reason, "AI: leaving run Queued");
                    return Ok(());
                }
                Err(error) => {
                    tracing::error!(%rid, %error, "AI: leaving run Queued: its claim gates could not be read");
                    return Ok(());
                }
            }

            // Atomic conditional claim: Queued -> Running.
            let now = Utc::now();
            let claimed = sqlx::query(
                r#"UPDATE "AIRun"
                   SET "status" = 'Running',
                       "startedAt" = $2,
                       "lastHeartbeatAt" = $2,
                       "attemptCount" = COALESCE("attemptCount", 0) + 1,
                       "updatedAt" = $2
                   WHERE "_id" = $1
                     AND "status" = 'Queued'
                     AND "deletedAt" IS NULL
                   RETURNING "attemptCount", "runType", "projectId""#,
            )
            .bind(rid)
            .bind(now)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| HandlerError::Failed(e.to_string()))?;

            let Some(claimed) = claimed else {
                return Ok(());
            };
            let failed = |error: sqlx::Error| HandlerError::Failed(error.to_string());
            let run = ClaimedRun {
                id: rid,
                project_id: claimed.try_get("projectId").map_err(failed)?,
                run_type: claimed.try_get("runType").map_err(failed)?,
                attempt: claimed.try_get("attemptCount").map_err(failed)?,
            };

            if *self.shutdown_begun.borrow() {
                return self.hand_back_idle(&run).await;
            }

            // Preserve cooperative pause point for graceful shutdown hand-back tests.
            if data
                .get("holdUntilShutdown")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                let _ = sqlx::query(
                    r#"INSERT INTO "AIRunEvent"
                       ("_id", "version", "projectId", "aiRunId", "eventType")
                       VALUES ($1, 1, $2, $3, 'RunStarted')"#,
                )
                .bind(Uuid::new_v4())
                .bind(run.project_id)
                .bind(rid)
                .execute(&self.pool)
                .await;
                let mut rx = self.shutdown_begun.clone();
                let _ = rx.wait_for(|shutting_down| *shutting_down).await;
                return self.hand_back_idle(&run).await;
            }

            let work = async {
                if let Some(run) = SecurityCaseRun::of(&queued) {
                    return run_security_case(&self.services, run).await;
                }
                let executed =
                    execute_queued_ai_run(&self.services.runs, Some(rid), None, project_id_hint);
                if let Err(err) = executed.await {
                    tracing::warn!(%rid, error = %err, "AIInvestigation execution failed");
                }
            };
            tokio::select! {
                () = work => {}
                // The attempt is dropped before this goes on: it writes nothing more.
                () = self.handed_back_on_shutdown(&run) => self.begin_elsewhere(&run).await,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_ai::billing::{AiBilling, RechargeGuard};
    use ou_ai::daily_usage::AiDailyUsageCounter;
    use ou_ai::llm::LLMClient;
    use ou_ai::store::pg::PgAiStore;
    use ou_ai::usage::AiUsage;
    use ou_ai::{AiService, LlmCompletionBackend, QueuedRunServices};
    use ou_cache::LocalCacheBackend;
    use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_domain_security::playbook::run_hooks::EngineOneStepRunStarter;
    use ou_workers::catalog::{JobDomain, JobKind};
    use ou_workers::execution::JobDeadline;
    use ou_workers::ExecutorDeps;
    use serde_json::json;

    fn spec(name: &'static str) -> &'static JobSpec {
        Box::leak(Box::new(JobSpec {
            name,
            domain: JobDomain::Ai,
            kind: JobKind::OneOff,
            queue: QueueName::Worker,
            timeout_ms: 60_000,
            allow_overlap: false,
            is_enterprise: false,
        }))
    }

    #[tokio::test]
    async fn ai_executors_and_live_consumer_execute_against_postgres(
    ) -> Result<(), Box<dyn std::error::Error>> {
        crate::test_logged();
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let local = Arc::new(LocalCacheBackend::new(64));
        let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
        let usage = AiUsage::new(
            store.clone(),
            store.clone(),
            store.clone(),
            AiDailyUsageCounter::without_valkey(),
            false,
        );
        let billing = AiBilling::new(
            store.clone(),
            RechargeGuard::new(local.clone(), local.clone()),
            false,
            None,
        );
        let llm: Arc<dyn LlmCompletionBackend> = Arc::new(LLMClient::new());
        let ai_service = Arc::new(AiService::new(
            store.clone(),
            store.clone(),
            store,
            usage,
            billing,
            llm,
        ));
        let server_products = ServerProducts::new(Arc::clone(&service), "", false);

        // 1. AiRunQueueExecutor: all 4 valid jobs + unknown job
        let drafter = Arc::new(PostmortemDrafter::new(
            pool.clone(),
            Arc::clone(&service),
            Arc::clone(&ai_service) as Arc<dyn ProjectLlm>,
            "test-secret",
        ));
        let rq = AiRunQueueExecutor {
            pool: pool.clone(),
            project_llm: Arc::clone(&ai_service) as Arc<dyn ProjectLlm>,
            server_products: server_products.clone(),
            drafter,
            is_drafting: Arc::default(),
        };
        let ctx = WorkerJobContext::new(
            "test",
            QueueName::Worker,
            json!({}),
            JobDeadline::with_timeout(std::time::Duration::from_secs(30)),
        );
        for name in AI_RUN_QUEUE_JOBS {
            let res = rq.execute(spec(name), &ctx).await?;
            assert!(res.summary.contains(name));
        }
        assert!(rq.execute(spec("AIChat:UnknownJob"), &ctx).await.is_err());

        // 2. GitHubRunOutcomesExecutor & RevokeMintedTokensExecutor
        let code_hosts = CodeHosts::guarded(Arc::clone(&service), true);
        let gh_exec = GitHubRunOutcomesExecutor {
            sweep: GitHubRunOutcomeSweep::new(
                pool.clone(),
                Arc::clone(&service),
                None,
                "http://localhost/dashboard",
            ),
            code_hosts: CodeHostRunOutcomeSweep::new(
                pool.clone(),
                code_hosts.clone(),
                "http://localhost/dashboard",
            ),
        };
        let gh_res = gh_exec
            .execute(spec("AIAgent:ReportGitHubRunOutcomes"), &ctx)
            .await?;
        assert_eq!(gh_res.records_processed, 0);

        let revoke_exec = RevokeMintedTokensExecutor { code_hosts };
        let rev_res = revoke_exec
            .execute(spec("AIAgent:RevokeMintedRepositoryTokens"), &ctx)
            .await?;
        assert_eq!(rev_res.records_processed, 0);

        // 3. AiInsightScanExecutor
        let scanner = ou_ai::insight_scan::InsightScanner::new(
            pool.clone(),
            None,
            server_products.clone(),
            Some(local),
        );
        let insight_exec = AiInsightScanExecutor { scanner };
        let ins_res = insight_exec
            .execute(spec(AI_INSIGHT_SCAN_JOB_NAME), &ctx)
            .await?;
        assert!(ins_res.summary.contains(AI_INSIGHT_SCAN_JOB_NAME));

        // 4. LlmConnectionReadsExecutor: PullDueConnections + PullConnection missing ID + PullConnection missing row
        let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:58123"))?;
        let llm_exec = LlmConnectionReadsExecutor {
            pool: pool.clone(),
            service: Arc::clone(&service),
            clickhouse: ch,
            valkey: None,
            transport: ou_ai::llm_connections::guarded_transport(true, "1.0.0"),
            chat_importer: None,
            telemetry_ingestion_disabled: false,
        };
        assert!(format!("{llm_exec:?}").contains("LlmConnectionReadsExecutor"));
        let due_res = llm_exec
            .execute(spec(LLM_CONNECTION_PULL_DUE_JOB), &ctx)
            .await?;
        assert_eq!(due_res.records_processed, 0);
        assert!(llm_exec
            .execute(spec("LlmObservability:PullConnection"), &ctx)
            .await
            .is_err());
        let pull_ctx = WorkerJobContext::new(
            "LlmObservability:PullConnection",
            QueueName::Worker,
            json!({ "data": { "connectionId": Uuid::new_v4().to_string() } }),
            JobDeadline::with_timeout(std::time::Duration::from_secs(30)),
        );
        let pull_res = llm_exec
            .execute(spec("LlmObservability:PullConnection"), &pull_ctx)
            .await?;
        assert_eq!(pull_res.records_processed, 0);

        // 5. LiveAiInvestigationConsumer: missing IDs, shutdown active, missing AIRun, subject-lane exclusion, holdUntilShutdown hand-back
        let (tx, rx) = watch::channel(false);
        let consumer = LiveAiInvestigationConsumer {
            pool: pool.clone(),
            services: CaseRunServices {
                runs: QueuedRunServices {
                    pool: pool.clone(),
                    clickhouse: None,
                    project_llm: Arc::clone(&ai_service) as Arc<dyn ProjectLlm>,
                    run_limits: Arc::new(ou_ai::PgAiRunLimitsReader::new(pool.clone())),
                    external_mcp: None,
                    model_service: Some(Arc::clone(&service)),
                    remediation: None,
                    recording_sample_percent: 0,
                },
                deps: ExecutorDeps::new(
                    pool.clone(),
                    Arc::clone(&service),
                    Arc::new(LocalCacheBackend::new(16)),
                ),
                starter: Arc::new(EngineOneStepRunStarter::new(Arc::clone(&service))),
            },
            server_products: Some(server_products),
            shutdown_begun: rx,
        };
        assert!(format!("{consumer:?}").contains("LiveAiInvestigationConsumer"));
        // A message that names no run is dropped
        consumer.run(ctx.clone()).await?;
        // Wrapped payload with non-existent runId returns Ok
        let missing_ctx = WorkerJobContext::new(
            "RunAIInvestigation",
            QueueName::AIInvestigation,
            json!({ "jobName": "RunAIInvestigation", "data": { "runId": Uuid::new_v4().to_string() } }),
            JobDeadline::with_timeout(std::time::Duration::from_secs(10)),
        );
        consumer.run(missing_ctx).await?;

        // Active subject lane exclusion on incident
        let project_id = Uuid::new_v4();
        let inc_state = Uuid::new_v4();
        let inc_sev = Uuid::new_v4();
        let inc_id = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'AI Exec', 'ai-exec')"#)
            .bind(project_id).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Open', 'ai-open', '#ef4444', 1)"#)
            .bind(inc_state).bind(project_id).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Sev1', 'ai-sev1', '#ef4444', 1)"#)
            .bind(inc_sev).bind(project_id).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId") VALUES ($1, 1, $2, 'Inc', 'ai-inc', $3, $4)"#)
            .bind(inc_id).bind(project_id).bind(inc_state).bind(inc_sev).execute(&pool).await?;
        let run_active = Uuid::new_v4();
        let run_queued = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "triggeredByIncidentId")
               VALUES ($1, 1, $3, 'IncidentInvestigation', 'Running', $4),
                      ($2, 1, $3, 'IncidentInvestigation', 'Queued', $4)"#,
        )
        .bind(run_active).bind(run_queued).bind(project_id).bind(inc_id)
        .execute(&pool).await?;
        let lane_ctx = WorkerJobContext::new(
            "RunAIInvestigation",
            QueueName::AIInvestigation,
            json!({ "runId": run_queued.to_string() }),
            JobDeadline::with_timeout(std::time::Duration::from_secs(10)),
        );
        consumer.run(lane_ctx).await?;
        // Still Queued because run_active is Running on the same incident!
        let status: String = sqlx::query_scalar(r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run_queued)
            .fetch_one(&pool)
            .await?;
        assert_eq!(status, "Queued");

        // Complete the active run, then run with holdUntilShutdown and trigger shutdown -> hand-back!
        sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Completed' WHERE "_id" = $1"#)
            .bind(run_active)
            .execute(&pool)
            .await?;
        // Handed back and claimed again, its start is that of the new claim: it reads all anew.
        let mut starts = Vec::new();
        for _ in 0..2 {
            let _ = tx.send(false);
            let tx_clone = tx.clone();
            let hold_ctx = WorkerJobContext::new(
                "RunAIInvestigation",
                QueueName::AIInvestigation,
                json!({ "runId": run_queued.to_string(), "holdUntilShutdown": true }),
                JobDeadline::with_timeout(std::time::Duration::from_secs(10)),
            );
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                let _ = tx_clone.send(true);
            });
            consumer.run(hold_ctx).await?;
            let started: chrono::DateTime<Utc> = sqlx::query_scalar(
                r#"SELECT "startedAt" FROM "AIRun" WHERE "_id" = $1 AND "status" = 'Queued'"#,
            )
            .bind(run_queued)
            .fetch_one(&pool)
            .await?;
            starts.push(started);
        }
        assert!(starts[0] < starts[1], "{starts:?}");
        // Shutdown active skips claiming immediately
        let shut_ctx = WorkerJobContext::new(
            "RunAIInvestigation",
            QueueName::AIInvestigation,
            json!({ "runId": run_queued.to_string() }),
            JobDeadline::with_timeout(std::time::Duration::from_secs(10)),
        );
        consumer.run(shut_ctx).await?;

        // 6. A message that names a case and no run starts none: a look at a case is a run that
        // its own clock queued, once the project's gates let it. Then dead-pool error paths.
        let _ = tx.send(false);
        let runs = r#"SELECT COUNT(*) FROM "AIRun""#;
        let before: i64 = sqlx::query_scalar(runs).fetch_one(&pool).await?;
        let sc_ctx = WorkerJobContext::new(
            "RunAIInvestigation",
            QueueName::AIInvestigation,
            json!({ "securityCaseId": Uuid::new_v4().to_string(), "projectId": project_id.to_string() }),
            JobDeadline::with_timeout(std::time::Duration::from_secs(10)),
        );
        consumer.run(sc_ctx).await?;
        assert_eq!(
            before,
            sqlx::query_scalar::<_, i64>(runs).fetch_one(&pool).await?
        );

        let dead_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(50))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let dead_svc = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(dead_pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let dead_hosts = CodeHosts::guarded(Arc::clone(&dead_svc), true);
        let dead_gh = GitHubRunOutcomesExecutor {
            sweep: GitHubRunOutcomeSweep::new(
                dead_pool.clone(),
                Arc::clone(&dead_svc),
                None,
                "http://localhost/dashboard",
            ),
            code_hosts: CodeHostRunOutcomeSweep::new(
                dead_pool.clone(),
                dead_hosts.clone(),
                "http://localhost/dashboard",
            ),
        };
        assert!(dead_gh
            .execute(spec("AIAgent:ReportGitHubRunOutcomes"), &ctx)
            .await
            .is_err());
        let dead_rev = RevokeMintedTokensExecutor {
            code_hosts: dead_hosts,
        };
        assert!(dead_rev
            .execute(spec("AIAgent:RevokeMintedRepositoryTokens"), &ctx)
            .await
            .is_err());
        Ok(())
    }
}

#[cfg(test)]
#[path = "ai_executors_error_tests.rs"]
mod ai_executors_error_tests;

#[cfg(test)]
#[path = "ai_run_time_tests.rs"]
mod ai_run_time_tests;
