//! Applies its project's label and owner rules to a new resource when whoever made it did not get
//! to it ([`ou_model_hooks::resource_rules::APPLY_RULES_JOB`]).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::support::{failed, ExecutorDeps};
use crate::queues::QueueName;
use async_trait::async_trait;
use ou_model_hooks::resource_rules::{apply_queued_rules, APPLY_RULES_JOB};
use ou_model_hooks::DashboardUrl;
use std::sync::Arc;

static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 1] = [JobSpec {
    name: APPLY_RULES_JOB,
    domain: JobDomain::Platform,
    kind: JobKind::OneOff,
    queue: QueueName::Worker,
    timeout_ms: 300_000,
    allow_overlap: false,
    is_enterprise: false,
}];

pub(crate) fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor = ApplyRules { deps: deps.clone() };
    registry.register_job(APPLY_RULES_JOB, Arc::new(executor));
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
}

#[derive(Debug)]
struct ApplyRules {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for ApplyRules {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deps = &self.deps;
        let dashboard_url = DashboardUrl::from_env(&deps.env);
        let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
        apply_queued_rules(&deps.pool, &deps.service, &dashboard_url, data)
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: 1,
            summary: "Applied its project's rules to a new resource.".to_string(),
        })
    }
}
