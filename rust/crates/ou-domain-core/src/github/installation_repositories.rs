//! What a delivery of the GitHub App says of the repositories an installation reaches: those that
//! were added are imported to the projects on it, and those that were taken out are removed.
//!
//! GitHub does not send a delivery again by itself. So the job [`UPDATE_REPOSITORIES_JOB`] is
//! queued before any of it is done: the server that took the delivery does it at once, and the job
//! what could not be done then ([`ou_workers::after_a_change`]).

use super::github_webhooks::extract_installation_id;
use super::LiveGitHubClient;
use crate::state::{
    CoreDomainState, CoreStore, GitHubAppConfig, GitHubClient, GitHubInstallationRepository,
};
use crate::{DomainError, PgCoreStore};
use async_trait::async_trait;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::StepsLeft;
use ou_workers::after_a_change::{job_of_change, settle};
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::queues::QueueName;
use ou_workers::{ExecutorDeps, JOB_BACKOFF_DELAY_FIELD};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

/// The job that does what could not be done of a delivery at once.
const UPDATE_REPOSITORIES_JOB: &str = "GitHubApp:UpdateRepositories";

/// How long the server that took a delivery has for it before the job begins: an organization may
/// have thousands of repositories, and two that import them at once could add one twice.
const HELD_FOR: Duration = Duration::from_secs(10 * 60);

/// The wait for its second try, doubled for each one after it: the fifth, which is the last, comes
/// half an hour after the first.
const TRIED_AGAIN_AFTER_MS: u64 = 120_000;

/// What GitHub is answered when a delivery could not be kept.
const NOT_KEPT_MESSAGE: &str =
    "OneUptime cannot take this delivery just now. Please redeliver it in a while.";

static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 1] = [JobSpec {
    name: UPDATE_REPOSITORIES_JOB,
    domain: JobDomain::Integrations,
    kind: JobKind::OneOff,
    queue: QueueName::Worker,
    timeout_ms: 300_000,
    allow_overlap: false,
    is_enterprise: false,
}];

/// What a delivery says of an installation's repositories, as its job is told.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RepositoriesChange {
    installation_id: String,
    /// Whether some were added. All the installation reaches are imported then: a delivery does
    /// not say all that is kept of a repository, such as its default branch.
    are_added: bool,
    /// The full names of those that were taken out of it.
    removed: Vec<String>,
}

impl RepositoriesChange {
    /// What the delivery of `event` says of them, if anything.
    pub(super) fn of(event: &str, payload: &Value) -> Option<Self> {
        let listed = |key: &str| {
            let list = payload.get(key).and_then(Value::as_array);
            list.map(Vec::as_slice).unwrap_or_default()
        };
        let (are_added, removed) = match event {
            "installation" => (payload["action"] == "created", Vec::new()),
            "installation_repositories" => {
                let names = listed("repositories_removed")
                    .iter()
                    .filter_map(|repository| repository["full_name"].as_str());
                (
                    !listed("repositories_added").is_empty(),
                    names.map(str::to_string).collect(),
                )
            }
            _ => return None,
        };
        if !are_added && removed.is_empty() {
            return None;
        }
        Some(Self {
            installation_id: extract_installation_id(payload)?,
            are_added,
            removed,
        })
    }

    /// Makes it, or has the job do what could not be done. The error says that it could not be
    /// kept, and that nothing was done.
    pub(super) async fn make(&self, state: &CoreDomainState) -> Result<(), DomainError> {
        let (store, github) = (state.store.as_ref(), state.github_client.as_ref());
        let left = StepsLeft::default();
        let Some(pool) = store.pg_pool() else {
            self.update(store, github, false, &left).await;
            return Ok(());
        };
        let job = self.job();
        queue(&job, pool).await.map_err(|error| {
            tracing::error!(
                installation_id = %self.installation_id,
                %error,
                "GitHub webhook: could not keep what a delivery says of an installation's repositories"
            );
            DomainError::ServiceUnavailable(NOT_KEPT_MESSAGE.to_string())
        })?;
        self.update(store, github, false, &left).await;
        settle(pool, &job, &left).await;
        Ok(())
    }

    fn job(&self) -> JobWithRecord {
        let mut job = job_of_change(UPDATE_REPOSITORIES_JOB, self);
        job.held_for = HELD_FOR;
        job.payload[JOB_BACKOFF_DELAY_FIELD] = json!(TRIED_AGAIN_AFTER_MS);
        job
    }

    /// Does what it says. What could not be done is said to be `left`, and the log says why.
    ///
    /// A job does it `later`: a repository that is back in the installation by then stays.
    async fn update(
        &self,
        store: &dyn CoreStore,
        github: &dyn GitHubClient,
        is_later: bool,
        left: &StepsLeft,
    ) {
        let installation_id = self.installation_id.as_str();
        let mut removed = self.removed.clone();
        if self.are_added || is_later {
            match reached_by(store, github, installation_id).await {
                Ok((projects, repositories)) => {
                    if self.are_added {
                        import(store, installation_id, &projects, &repositories, left).await;
                    }
                    if is_later {
                        removed.retain(|name| {
                            let mut reached = repositories.iter();
                            !reached.any(|there| there.full_name.eq_ignore_ascii_case(name))
                        });
                    }
                }
                Err(error) => {
                    tracing::error!(
                        %installation_id,
                        %error,
                        "GitHub App: could not read which repositories an installation reaches"
                    );
                    left.leave();
                    if is_later {
                        return;
                    }
                }
            }
        }
        if removed.is_empty() {
            return;
        }
        let gone = store
            .remove_github_repositories_for_installation(installation_id, &removed)
            .await;
        if let Err(error) = gone {
            tracing::error!(
                %installation_id,
                %error,
                "GitHub App: could not remove the repositories that were taken out of an installation"
            );
            left.leave();
        }
    }
}

async fn queue(job: &JobWithRecord, pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut connection = pool.acquire().await?;
    job.queue_on(&mut connection).await
}

/// The projects that are on the installation, and the repositories it reaches: GitHub is not asked
/// for those where no project is.
async fn reached_by(
    store: &dyn CoreStore,
    github: &dyn GitHubClient,
    installation_id: &str,
) -> Result<(Vec<String>, Vec<GitHubInstallationRepository>), DomainError> {
    let projects = store
        .list_project_ids_for_github_installation(installation_id)
        .await?;
    let repositories = if projects.is_empty() {
        Vec::new()
    } else {
        github
            .list_installation_repositories(installation_id)
            .await?
    };
    Ok((projects, repositories))
}

async fn import(
    store: &dyn CoreStore,
    installation_id: &str,
    projects: &[String],
    repositories: &[GitHubInstallationRepository],
    left: &StepsLeft,
) {
    for project_id in projects {
        let imported = store
            .import_github_repositories_for_project(project_id, installation_id, repositories)
            .await;
        if let Err(error) = imported {
            tracing::error!(
                %project_id,
                %installation_id,
                %error,
                "GitHub App: could not import an installation's repositories to a project"
            );
            left.leave();
        }
    }
}

#[derive(Debug)]
struct UpdateRepositories {
    store: PgCoreStore,
    github: Arc<dyn GitHubClient>,
}

#[async_trait]
impl DomainJobExecutor for UpdateRepositories {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let change = RepositoriesChange::deserialize(&ctx.payload["data"])
            .map_err(|error| HandlerError::Failed(error.to_string()))?;
        let left = StepsLeft::default();
        change
            .update(&self.store, self.github.as_ref(), true, &left)
            .await;
        let installation_id = &change.installation_id;
        if left.are_any() {
            return Err(HandlerError::Failed(format!(
                "Not all repositories of GitHub App installation {installation_id} could be updated: the log says why."
            )));
        }
        Ok(JobExecutionResult {
            records_processed: 1,
            summary: format!(
                "Updated the repositories of GitHub App installation {installation_id}."
            ),
        })
    }
}

/// Puts the job on the worker's executors.
pub(crate) fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
    let github = LiveGitHubClient::new(GitHubAppConfig::from_env(&deps.env));
    let executor = UpdateRepositories {
        store: PgCoreStore::new(deps.pool.clone()).with_records(Arc::clone(&deps.service)),
        github: Arc::new(github),
    };
    registry.register_job(UPDATE_REPOSITORIES_JOB, Arc::new(executor));
}

#[cfg(test)]
mod tests {
    use super::super::github_webhooks::extract_repos_from_payload_array;
    use super::*;
    use crate::state::CoreDomainConfig;
    use ou_base_api::{AuthResolver, InMemoryAuthResolver};
    use ou_db_pg::testing::Outage;
    use ou_workers::execution::JobDeadline;
    use parking_lot::Mutex;
    use std::future::pending;

    type AnyError = Box<dyn std::error::Error + Send + Sync>;
    type TestResult = Result<(), AnyError>;

    /// A GitHub whose installation reaches these repositories, or that never answers.
    #[derive(Debug, Default)]
    struct GitHub(Mutex<Option<Vec<&'static str>>>);

    #[async_trait]
    impl GitHubClient for GitHub {
        async fn list_installation_choices(&self, _: &str) -> Result<Vec<Value>, DomainError> {
            Ok(Vec::new())
        }

        async fn list_installation_repositories(
            &self,
            _: &str,
        ) -> Result<Vec<GitHubInstallationRepository>, DomainError> {
            let reached = self.0.lock().clone();
            let Some(names) = reached else {
                return pending().await;
            };
            let names: Vec<_> = names
                .iter()
                .map(|name| json!({ "full_name": name }))
                .collect();
            Ok(extract_repos_from_payload_array(&names))
        }
    }

    /// A project on installation 10043, the server it is on, and the worker that runs its jobs.
    struct Acme {
        pool: PgPool,
        github: Arc<GitHub>,
        server: CoreDomainState,
        worker: UpdateRepositories,
    }

    impl Acme {
        async fn start(pool: PgPool) -> Result<Self, AnyError> {
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId",
                       "gitHubAppInstallationId")
                   VALUES (gen_random_uuid(), 1, 'Acme', 'acme', 'growth-plan', '10043')"#,
            )
            .execute(&pool)
            .await?;
            let github = Arc::new(GitHub::default());
            let store = PgCoreStore::new(pool.clone());
            let auth: Arc<dyn AuthResolver> = Arc::new(InMemoryAuthResolver::new("a-test-secret"));
            let mut server = CoreDomainState::with_in_memory_providers(
                CoreDomainConfig::default(),
                auth,
                Arc::new(store.clone()),
            );
            server.github_client = Arc::clone(&github) as Arc<dyn GitHubClient>;
            Ok(Self {
                worker: UpdateRepositories {
                    store,
                    github: Arc::clone(&github) as Arc<dyn GitHubClient>,
                },
                pool,
                github,
                server,
            })
        }

        /// What the server does with the delivery that `added` came to the installation and
        /// `removed` were taken out of it, which `reaches` these from now on.
        async fn delivery(
            &self,
            added: &[&str],
            removed: &[&str],
            reaches: Option<&[&'static str]>,
        ) -> TestResult {
            *self.github.0.lock() = reaches.map(<[&str]>::to_vec);
            let named = |names: &[&str]| -> Vec<Value> {
                let names = names.iter();
                names.map(|name| json!({ "full_name": name })).collect()
            };
            let payload = json!({
                "installation": { "id": 10043 },
                "repositories_added": named(added),
                "repositories_removed": named(removed),
            });
            let change = RepositoriesChange::of("installation_repositories", &payload)
                .ok_or("it says nothing of repositories")?;
            Ok(change.make(&self.server).await?)
        }

        /// The names of the project's repositories.
        async fn repositories(&self) -> Result<Vec<String>, AnyError> {
            Ok(sqlx::query_scalar(
                r#"SELECT "repositoryName"::text FROM "CodeRepository" ORDER BY "repositoryName""#,
            )
            .fetch_all(&self.pool)
            .await?)
        }

        async fn jobs(&self) -> Result<i64, AnyError> {
            Ok(sqlx::query_scalar(
                r#"SELECT count(*) FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1"#,
            )
            .bind(UPDATE_REPOSITORIES_JOB)
            .fetch_one(&self.pool)
            .await?)
        }

        /// Runs the jobs that wait as the worker does.
        async fn run_jobs(&self) -> TestResult {
            let waiting: Vec<Value> = sqlx::query_scalar(
                r#"DELETE FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1 RETURNING "payload""#,
            )
            .bind(UPDATE_REPOSITORIES_JOB)
            .fetch_all(&self.pool)
            .await?;
            for payload in waiting {
                let (name, until) = (UPDATE_REPOSITORIES_JOB, JobDeadline::none());
                let ctx = WorkerJobContext::new(name, QueueName::Worker, payload, until);
                let [spec] = &JOBS_NODE_DID_NOT_HAVE;
                self.worker.execute(spec, &ctx).await?;
            }
            Ok(())
        }
    }

    /// #18860
    #[tokio::test]
    async fn a_repository_follows_its_installation_also_when_the_first_try_did_not_get_there(
    ) -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let acme = Acme::start(pool.clone()).await?;

        // The server stops while GitHub has not answered.
        let is_kept = async {
            while !matches!(acme.jobs().await, Ok(1)) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            biased;
            taken = acme.delivery(&["acme/api"], &[], None) => {
                return Err(format!("GitHub did not answer: {taken:?}").into());
            }
            () = is_kept => {}
        }
        assert_eq!(acme.repositories().await?, Vec::<String>::new());
        *acme.github.0.lock() = Some(vec!["acme/api", "acme/web"]);
        acme.run_jobs().await?;
        assert_eq!(acme.repositories().await?, ["api", "web"]);

        // The database takes no change of a repository.
        let outage = Outage::of_writes(&pool, &["CodeRepository"]).await?;
        let reached = ["acme/shop", "acme/web"];
        let news = || acme.delivery(&["acme/shop"], &["acme/api"], Some(&reached));
        news().await?;
        assert!(acme.run_jobs().await.is_err(), "the job is tried again");
        news().await?;
        outage.end(&pool).await?;
        assert_eq!(acme.repositories().await?, ["api", "web"]);
        acme.run_jobs().await?;
        assert_eq!(acme.repositories().await?, ["shop", "web"]);

        // What is done at once leaves no job.
        acme.delivery(&[], &["acme/shop"], Some(&["acme/web"]))
            .await?;
        assert_eq!(acme.repositories().await?, ["web"]);
        assert_eq!(acme.jobs().await?, 0);
        Ok(())
    }

    /// The job of a removal comes later than one that brings the repository back.
    #[tokio::test]
    async fn a_repository_that_is_back_in_its_installation_stays() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let acme = Acme::start(pool.clone()).await?;
        let both = ["acme/api", "acme/web"];
        acme.delivery(&both, &[], Some(&both)).await?;
        let outage = Outage::of_writes(&pool, &["CodeRepository"]).await?;
        acme.delivery(&[], &both, Some(&[])).await?;
        outage.end(&pool).await?;
        assert_eq!(acme.repositories().await?, ["api", "web"]);
        *acme.github.0.lock() = Some(vec!["acme/web"]);
        assert_eq!(acme.jobs().await?, 1);
        acme.run_jobs().await?;
        assert_eq!(acme.repositories().await?, ["web"]);
        Ok(())
    }
}
