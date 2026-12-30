//! The jobs over the fixes OneUptime AI proposes and makes (`ou_ai::auto_remediation`, #14507),
//! as the background jobs run them: each tick reads and writes through the jobs' own stores,
//! posts through the server's workspace engine, and names the product as the installation does.
//! And the hourly look at how much OneUptime AI may do without asking
//! (`ou_ai::adaptive_autonomy`), which emails a project's owners.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_ai::adaptive_autonomy::{self, AutonomyServices};
use ou_ai::auto_remediation::approved_plan::run_approved_plan;
use ou_ai::auto_remediation::{stranded, verifier, RemediationServices};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::external_mcp::toolkit::ExternalMcpAccess;
use ou_ai::remediation::RUN_APPROVED_PLAN_JOB;
use ou_cache::redis_semaphore::Semaphore;
use ou_db_pg::server_products::ServerProducts;
use ou_model_hooks::resource_ai_access::fix_again::{DecideFixesAgain, DECIDE_FIXES_AGAIN_JOB};
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::queues::QueueName;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use uuid::Uuid;

/// The run of an approved fix's commands, queued once a person approved it, and the decision
/// about what waited for a link, for Fixes or for an AI agent, queued once that is there. Node did
/// both in the process that took the request; here a worker does, so a server that restarts does
/// not lose them. Five commands, each with its minute to be taken, its five minutes to run and the
/// reads around it, fit in the time of the first; the most records one cause is decided about,
/// each waiting for its lock, in that of the second.
static QUEUED_JOBS: [JobSpec; 2] = [
    queued(RUN_APPROVED_PLAN_JOB, 45),
    queued(DECIDE_FIXES_AGAIN_JOB, 30),
];

/// A queued job that has `minutes` to run.
const fn queued(name: &'static str, minutes: u64) -> JobSpec {
    JobSpec {
        name,
        domain: JobDomain::Ai,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: minutes * 60 * 1000,
        allow_overlap: false,
        is_enterprise: false,
    }
}

/// How long before the hourly evaluation's time is over it starts no further project.
pub(crate) const START_RESERVE_MS: u64 = 2 * 60 * 1000;

/// Registers the jobs over OneUptime AI's fixes, which read and write through `deps`, on a
/// server with the products `products` has on and its dashboard at `dashboard_url`, asking in
/// Code through `code`.
pub fn register_executors(
    executors: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    products: ServerProducts,
    dashboard_url: String,
    external_mcp: ExternalMcpAccess,
    code: Arc<CodeTaskApiState>,
) {
    executors.register_job(
        adaptive_autonomy::JOB_NAME,
        Arc::new(EvaluateAutonomy {
            deps: deps.clone(),
            dashboard_url: dashboard_url.clone(),
        }),
    );
    let stores = Stores {
        deps: deps.clone(),
        products,
        dashboard_url: dashboard_url.clone(),
        external_mcp,
        code,
    };
    executors.register_job(
        stranded::JOB_NAME,
        Arc::new(SettleStrandedFixes(stores.clone())),
    );
    executors.register_job(verifier::JOB_NAME, Arc::new(VerifyFixes(stores.clone())));
    executors.register_extra_jobs(&QUEUED_JOBS);
    executors.register_job(RUN_APPROVED_PLAN_JOB, Arc::new(RunApprovedPlan(stores)));
    executors.register_job(DECIDE_FIXES_AGAIN_JOB, Arc::new(DecideAgain(deps.clone())));
}

/// What the jobs read, write and post through.
#[derive(Clone)]
struct Stores {
    deps: ExecutorDeps,
    products: ServerProducts,
    dashboard_url: String,
    /// What a fix of changes through MCP servers is made and undone through.
    external_mcp: ExternalMcpAccess,
    /// What a kubectl fix a GitOps controller puts back gets its lasting pull request through.
    code: Arc<CodeTaskApiState>,
}

impl std::fmt::Debug for Stores {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stores")
            .field("deps", &self.deps)
            .field("products", &self.products)
            .field("external_mcp", &self.external_mcp)
            .finish_non_exhaustive()
    }
}

impl Stores {
    /// The services of one tick, with the name the product goes by now.
    async fn services(&self) -> RemediationServices {
        let deps = &self.deps;
        let telemetry = deps.clickhouse.as_ref().and_then(|clickhouse| {
            crate::features::ai_clickhouse_query_client(&deps.env, clickhouse)
        });
        RemediationServices::new(
            deps.pool.clone(),
            Arc::clone(&deps.service),
            Arc::clone(&deps.workspace_messaging),
        )
        .with_product_name(deps.branding.product_name().await)
        .with_dashboard_url(Some(self.dashboard_url.clone()))
        .with_clickhouse(telemetry)
        .with_server_products(self.products.clone())
        .with_external_mcp(Some(self.external_mcp.clone()))
        .with_code(Some(Arc::clone(&self.code)))
    }
}

/// `AutoRemediation:SettleStrandedSuggestions` ([`ou_ai::auto_remediation::stranded`]).
#[derive(Debug)]
struct SettleStrandedFixes(Stores);

#[async_trait]
impl DomainJobExecutor for SettleStrandedFixes {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deadline = ctx.deadline.clone();
        let keep_going = move || !deadline.has_passed();
        let services = self.0.services().await;
        let report = stranded::settle_stranded_suggestions(&services, Utc::now(), &keep_going)
            .await
            .map_err(|error| {
                HandlerError::failed_because(
                    format!("The stranded fixes could not be read: {error}"),
                    &error,
                )
            })?;
        if report.failed > 0 {
            ctx.report.partial(
                "fixes",
                report.failed,
                report.settled(),
                report.first_error.clone(),
            );
        }
        Ok(JobExecutionResult {
            records_processed: report.settled(),
            summary: format!("{}: {}", spec.name, report.summary()),
        })
    }
}

/// `AutoRemediation:VerifyRemediations` ([`ou_ai::auto_remediation::verifier`]).
#[derive(Debug)]
struct VerifyFixes(Stores);

#[async_trait]
impl DomainJobExecutor for VerifyFixes {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deadline = ctx.deadline.clone();
        let keep_going = move || !deadline.has_passed();
        let services = self.0.services().await;
        let report = verifier::verify_remediations(&services, Utc::now(), &keep_going)
            .await
            .map_err(|error| {
                HandlerError::failed_because(
                    format!("The fixes that are being watched could not be read: {error}"),
                    &error,
                )
            })?;
        if report.errors > 0 {
            ctx.report.partial(
                "fixes",
                report.errors,
                report.settled() + report.waiting,
                report.first_error.clone(),
            );
        }
        Ok(JobExecutionResult {
            records_processed: report.settled(),
            summary: format!("{}: {}", spec.name, report.summary()),
        })
    }
}

/// The run of an approved fix's commands ([`ou_ai::auto_remediation::approved_plan`]).
#[derive(Debug)]
struct RunApprovedPlan(Stores);

#[async_trait]
impl DomainJobExecutor for RunApprovedPlan {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let fix = data
            .get("suggestionId")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| HandlerError::Failed("The job names no fix to run.".to_string()))?;
        let services = self.0.services().await;
        run_approved_plan(&services, fix).await;
        Ok(JobExecutionResult {
            records_processed: 1,
            summary: format!("{}: ran the commands of fix {fix}", spec.name),
        })
    }
}

/// `AutoRemediation:DecideAgain` ([`ou_ai::decide_fixes_again`]).
#[derive(Debug)]
struct DecideAgain(ExecutorDeps);

#[async_trait]
impl DomainJobExecutor for DecideAgain {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deps = &self.0;
        let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let job: DecideFixesAgain = serde_json::from_value(data.clone()).map_err(|error| {
            HandlerError::failed_because(
                format!("The job does not say what happened: {error}"),
                &error,
            )
        })?;
        let locks = Semaphore::from_backend(deps.valkey.as_deref());
        let decided = ou_ai::decide_fixes_again(&deps.pool, &locks, job)
            .await
            .map_err(HandlerError::Failed)?;
        Ok(JobExecutionResult {
            records_processed: u64::try_from(decided).unwrap_or(u64::MAX),
            summary: format!(
                "{}: decided again how to fix {decided} incidents and alerts",
                spec.name
            ),
        })
    }
}

/// `AI:EvaluateAdaptiveAutonomy` ([`ou_ai::adaptive_autonomy`]).
#[derive(Debug)]
struct EvaluateAutonomy {
    deps: ExecutorDeps,
    dashboard_url: String,
}

#[async_trait]
impl DomainJobExecutor for EvaluateAutonomy {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deps = &self.deps;
        let services = AutonomyServices {
            pool: deps.pool.clone(),
            db: Arc::clone(&deps.service),
            cache: Arc::clone(&deps.cache),
            dashboard_url: self.dashboard_url.clone(),
        };
        let deadline = ctx.deadline.clone();
        let has_time = move || {
            !deadline.has_passed()
                && deadline
                    .remaining_ms(Utc::now())
                    .is_none_or(|left| left >= START_RESERVE_MS)
        };
        let report = adaptive_autonomy::evaluate_all(&services, Utc::now(), &has_time)
            .await
            .map_err(|error| {
                HandlerError::failed_because(
                    format!("The projects could not be listed: {error}"),
                    &error,
                )
            })?;
        if report.failed > 0 {
            ctx.report.partial(
                "projects",
                report.failed,
                report.projects,
                report.first_error.clone(),
            );
        }
        Ok(JobExecutionResult {
            records_processed: report.turned_down,
            summary: format!("{}: {}", spec.name, report.summary()),
        })
    }
}
