//! Production reviews of pull requests (`ou_ai::production_review`), as this server composes
//! them: the queue a review is asked on - by Code's routes, a code host's webhook or the poll of
//! GitLab's, Forgejo's and Gitea's pull requests - the hosts a review reads its pull request
//! through and writes its comment to, and the two jobs that find those pull requests and begin
//! the reviews (`AIAgent:FindPullRequestsToReviewInProduction`,
//! `AIAgent:ReviewPullRequestsInProduction`).
//!
//! Every review is done on the server, never on a Runner: nothing is cloned and nothing a pull
//! request holds is run.

use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_fix::telemetry_scope::TelemetryScope;
use ou_ai::code_task::telemetry::TelemetryReads;
use ou_ai::code_task::RepositoryReaders;
use ou_ai::production_review::ask::ProductionReviewAsk;
use ou_ai::production_review::findings::FindingsReads;
use ou_ai::production_review::github_trigger::ProductionReviewGitHubTrigger;
use ou_ai::production_review::host::ProductionReviewHosts;
use ou_ai::production_review::poller::ProductionReviewPoller;
use ou_ai::production_review::queue::ProductionReviewQueue;
use ou_ai::production_review::repository_profile::{ClickHouseRepositoryReads, RepositoryProfile};
use ou_ai::production_review::runner::ProductionReviewRunner;
use ou_ai::production_review::scope::ProductionReviewScope;
use ou_ai::{GitHubApp, ProjectLlm};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_pg::server_products::ServerProducts;
use ou_domain_platform::data_observability::staging_comparison::StagingTableComparison;
use ou_domain_platform::data_observability::store_scanner::server_database_host_guard;
use ou_domain_platform::production_review::data_reads::ProductionReviewDataReads;
use ou_runtime::StartupGate;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;

use crate::database::AppDatabase;
use crate::datastores::Datastores;

/// The job that finds GitLab's, Forgejo's and Gitea's pull requests to review.
pub const FIND_PULL_REQUESTS_TO_REVIEW_JOB_NAME: &str =
    "AIAgent:FindPullRequestsToReviewInProduction";

/// The job that begins the reviews that are due.
pub const REVIEW_PULL_REQUESTS_JOB_NAME: &str = "AIAgent:ReviewPullRequestsInProduction";

/// The queue reviews are asked on: each pull request's asks under a lock every replica takes
/// (on Valkey, or the process's own without it).
pub fn queue(datastores: &Datastores) -> ProductionReviewQueue {
    ProductionReviewQueue::new(
        datastores.postgres.clone(),
        Semaphore::from_backend(datastores.cache.as_deref()),
    )
}

/// Where a review reads its pull request and writes its comment: GitHub's through the App
/// `github_app` (its review command named after the App's slug, as GitHub says it, or
/// `GITHUB_APP_NAME`'s), every other host's through the repository's connection and the egress
/// guard; what a host refused kept in `cache`.
pub fn hosts(
    env: &EnvSource,
    database: &AppDatabase,
    cache: Arc<dyn CacheBackend>,
    github_app: Option<Arc<GitHubApp>>,
) -> ProductionReviewHosts {
    let mut hosts = ProductionReviewHosts::new(database.service())
        .with_code_hosts(code_hosts(env, database))
        .with_cache(cache);
    if let Some(app) = github_app {
        hosts = hosts
            .with_github_app(app, None)
            .with_github_app_name(env.get_non_empty("GITHUB_APP_NAME"));
    }
    hosts
}

/// The connections GitLab, Forgejo and Gitea are reached through, past the egress guard.
fn code_hosts(env: &EnvSource, database: &AppDatabase) -> CodeHosts {
    let mut warnings = Vec::new();
    let block_private = crate::features::code_hosts_block_private_addresses(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    CodeHosts::guarded(database.service(), block_private)
}

/// What Code's routes ask for a review with (`ProductionReviewAsk`): one of a repository's
/// pull requests by its number, through the GitHub App `GITHUB_APP_*` configures or the
/// repository's connection.
pub fn ask(
    env: &EnvSource,
    datastores: &Datastores,
    database: &AppDatabase,
) -> ProductionReviewAsk {
    let cache = datastores.cache_backend();
    let github_app = crate::features::github_app(env).map(Arc::new);
    let hosts = hosts(env, database, Arc::clone(&cache), github_app.clone());
    let queue = queue(datastores);
    let trigger = github_app.map(|app| {
        ProductionReviewGitHubTrigger::new(datastores.postgres.clone(), app, queue.clone())
    });
    let poller = ProductionReviewPoller::new(
        datastores.postgres.clone(),
        hosts.clone(),
        queue.clone(),
        cache,
    );
    ProductionReviewAsk::new(database.service(), hosts, queue, trigger, poller)
}

/// What the two jobs are composed of, beyond the executors' dependencies.
pub struct ReviewJobs<'a> {
    pub env: &'a EnvSource,
    pub datastores: &'a Datastores,
    pub database: &'a AppDatabase,
    /// The project's model, as OneUptime AI's reads ask it.
    pub llm: Arc<dyn ProjectLlm>,
    /// The Profiler's reads, as OneUptime reads them: a repository's slow code.
    pub profiles: Arc<dyn TelemetryReads>,
    /// The products this server keeps on: nothing is polled or reviewed while Code is off.
    pub server_products: ServerProducts,
    /// Shuts the server down: the review it works on is handed to the next one.
    pub gate: StartupGate,
    /// Where the Dashboard is (`https://host/dashboard`), which a review links to.
    pub dashboard_url: String,
    /// The name the installation goes by, which a review's comment and check run carry.
    pub product_name: String,
}

/// The stores and the model are not printed.
impl std::fmt::Debug for ReviewJobs<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReviewJobs")
            .field("dashboard_url", &self.dashboard_url)
            .field("product_name", &self.product_name)
            .finish_non_exhaustive()
    }
}

/// Registers the two jobs' executors over `ou-workers`' stand-ins: the poll of GitLab's,
/// Forgejo's and Gitea's pull requests (GitHub's arrive by webhook), and the reviews, each read
/// against what production does with the pull request's code - its telemetry, the watched
/// tables its migrations change and the sensitive data it writes - with OneUptime AI's read
/// of it through the project's model. Answers what does the reviews: they go on behind their job,
/// so a server that stops waits for them itself ([`ProductionReviewRunner::finish`]).
pub fn register_executors(
    executors: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    jobs: ReviewJobs<'_>,
) -> ProductionReviewRunner {
    let ReviewJobs {
        env,
        datastores,
        database,
        llm,
        profiles,
        server_products,
        gate,
        dashboard_url,
        product_name,
    } = jobs;
    let pool = datastores.postgres.clone();
    let clickhouse = datastores.clickhouse.clone();
    let cache = datastores.cache_backend();
    let github_app = crate::features::github_app(env).map(Arc::new);
    let hosts = hosts(env, database, Arc::clone(&cache), github_app.clone());
    let queue = queue(datastores);
    executors.register_job(
        FIND_PULL_REQUESTS_TO_REVIEW_JOB_NAME,
        Arc::new(FindPullRequestsToReviewExecutor {
            poller: ProductionReviewPoller::new(
                pool.clone(),
                hosts.clone(),
                queue.clone(),
                Arc::clone(&cache),
            )
            .with_server_products(server_products.clone()),
        }),
    );
    // Which services a repository serves, worked out from its files as Code reads them.
    let mut readers =
        RepositoryReaders::new(database.service()).with_code_hosts(code_hosts(env, database));
    if let Some(app) = &github_app {
        readers = readers.with_github_app(Arc::clone(app));
    }
    let scope = Arc::new(ProductionReviewScope::new(Arc::new(
        TelemetryScope::new(database.service(), pool.clone()).with_readers(readers),
    )));
    // A customer's staging database is reached as Data Observability's collection reaches
    // one, past the same host guard.
    let staging = StagingTableComparison::new(
        pool.clone(),
        Arc::new(server_database_host_guard(deps)),
        deps.service.encryption_secret(),
        deps.env.previous_encryption_secret(),
    );
    let data = ProductionReviewDataReads::new(
        pool.clone(),
        Some(clickhouse.clone()),
        Arc::clone(&scope),
        Arc::clone(&llm),
        staging,
    );
    let runner = ProductionReviewRunner::new(
        pool.clone(),
        queue,
        hosts,
        scope,
        Arc::new(RepositoryProfile::new(
            Arc::new(ClickHouseRepositoryReads::new(
                clickhouse.clone(),
                pool.clone(),
                Some(profiles),
            )),
            Some(cache),
        )),
        Arc::new(FindingsReads::new(pool, Some(clickhouse))),
        llm,
        dashboard_url,
        product_name,
    )
    .with_data_reads(Arc::new(data))
    .with_counters(datastores.atomic_cache())
    .with_server_products(server_products)
    .with_gate(gate);
    executors.register_job(
        REVIEW_PULL_REQUESTS_JOB_NAME,
        Arc::new(ReviewPullRequestsExecutor {
            runner: runner.clone(),
        }),
    );
    runner
}

/// `AIAgent:FindPullRequestsToReviewInProduction`: every minute, each GitLab, Forgejo and Gitea
/// repository with Production Review on is read for the pull requests that changed since its
/// last read, and a review is asked for each that needs one. A tick starts no new read after
/// a few minutes ([`ou_ai::production_review::poller::POLL_TICK_BUDGET`]).
#[derive(Debug)]
struct FindPullRequestsToReviewExecutor {
    poller: ProductionReviewPoller,
}

#[async_trait]
impl DomainJobExecutor for FindPullRequestsToReviewExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let result = self.poller.poll_all().await.map_err(|error| {
            HandlerError::failed_because(
                format!("The repositories to poll for pull requests could not be read: {error}"),
                &error,
            )
        })?;
        Ok(JobExecutionResult {
            records_processed: u64::try_from(result.asked).unwrap_or(u64::MAX),
            summary: format!(
                "Asked for {} production review(s) in {} repository(ies) on GitLab, Forgejo or Gitea.",
                result.asked, result.repositories
            ),
        })
    }
}

/// `AIAgent:ReviewPullRequestsInProduction`: every minute, the reviews that are due are begun -
/// each claimed by one conditional update, so two workers never review one at once - and with
/// them those that a server left behind when it stopped. They go on behind the job: one may wait
/// for its model longer than the job may take.
#[derive(Debug)]
struct ReviewPullRequestsExecutor {
    runner: ProductionReviewRunner,
}

#[async_trait]
impl DomainJobExecutor for ReviewPullRequestsExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let begun = self.runner.begin_due_reviews().await.map_err(|error| {
            HandlerError::failed_because(
                format!("The production reviews that are due could not be read: {error}"),
                &error,
            )
        })?;
        Ok(JobExecutionResult {
            records_processed: u64::try_from(begun).unwrap_or(u64::MAX),
            summary: format!("Began to review {begun} pull request(s) against production."),
        })
    }
}

#[cfg(test)]
#[path = "production_reviews_tests.rs"]
mod production_reviews_tests;
