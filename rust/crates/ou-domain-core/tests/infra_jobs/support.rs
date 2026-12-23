//! What the jobs' tests share: the worker's stores on a test database, a job run as the worker
//! runs it, rows written with the foreign keys off, and what a run logs.

use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{CronRunReport, JobDeadline};
use ou_workers::{BrandingSource, ExecutorDeps};
use parking_lot::Mutex;
use serde_json::json;
use sqlx::{Connection, PgConnection, PgPool};
use std::future::Future;
use std::sync::Arc;
use tracing::instrument::WithSubscriber;
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

pub type AnyError = Box<dyn std::error::Error + Send + Sync>;
pub type TestResult = Result<(), AnyError>;

/// The worker's stores on `pool`: a service with no hooks, and a cache of their own.
pub fn deps(pool: &PgPool) -> ExecutorDeps {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(LocalCacheBackend::new(64)),
    )
}

/// An installation that set `name` as its product's name, or none.
#[derive(Debug, Clone, Copy)]
pub struct Named(pub Option<&'static str>);

#[async_trait::async_trait]
impl BrandingSource for Named {
    async fn product_name(&self) -> Option<String> {
        self.0.map(str::to_string)
    }
}

/// [`deps`], of an installation that set `name` as its product's name.
pub fn renamed_deps(pool: &PgPool, name: &'static str) -> ExecutorDeps {
    deps(pool).with_branding(Arc::new(Named(Some(name))))
}

/// Runs the job named `job_name` as the worker does: the executor the server's registry
/// resolves for its catalog entry.
pub async fn run_job(
    deps: &ExecutorDeps,
    job_name: &str,
) -> Result<Result<JobExecutionResult, HandlerError>, AnyError> {
    Ok(run_job_with_report(deps, job_name).await?.0)
}

/// [`run_job`], with the run's report: what a run that ends as failed once every step ran
/// recorded.
pub async fn run_job_with_report(
    deps: &ExecutorDeps,
    job_name: &str,
) -> Result<(Result<JobExecutionResult, HandlerError>, CronRunReport), AnyError> {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, deps);
    let spec = find_job_spec(job_name, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(job_name, spec.queue, json!({}), JobDeadline::none());
    let ran = registry.resolve(spec).execute(spec, &ctx).await;
    Ok((ran, ctx.report))
}

/// What `work` returns, and what the jobs log while it runs, one line for each event, as a
/// plain subscriber writes it. Only the jobs' own events: what the database driver says of a
/// slow statement on a busy machine is no line of theirs.
pub async fn logged_while<T>(work: impl Future<Output = T>) -> Result<(T, Vec<String>), AnyError> {
    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Lines {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let lines = Lines::default();
    let writer = lines.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .with_env_filter(EnvFilter::new("ou_domain_core::infra_jobs=trace"))
        .finish();
    let returned = work.with_subscriber(subscriber).await;
    let text = String::from_utf8(lines.0.lock().clone())?;
    Ok((returned, text.lines().map(str::to_string).collect()))
}

/// Somebody whose teams give them `permission` in `project`, signed in.
pub fn signed_in(user: Uuid, project: Uuid, permission: &str) -> InteractionProps {
    let project = project.to_string();
    let mut props = InteractionProps::for_user(user.to_string(), Some(&project));
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project.clone()],
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });
    props.user_tenant_access_permission.insert(
        project,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow(permission)],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// A connection of its own to `db` with the foreign keys off, as rows whose project, probe or
/// file the test does not make are written. It is no connection of the jobs' pool, which
/// checks every key.
pub async fn keyless(db: &TestPgDatabase) -> Result<PgConnection, sqlx::Error> {
    let mut conn = PgConnection::connect(db.url()).await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut conn)
        .await?;
    Ok(conn)
}
